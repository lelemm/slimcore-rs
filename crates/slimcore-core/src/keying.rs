//! Experimental DTLS 1.2 with mutual authentication and DTLS-SRTP.
//! Certificate exchange is out of band. Teams signaling, role selection and
//! use of this profile are unverified. No real session inputs are needed.

use crate::{
    media::MediaResult,
    voice::network::{RtpConfig, RtpTransport, SrtpKey, SrtpProtection},
};
use rtc_dtls::{
    config::{ClientAuthType, ConfigBuilder, ExtendedMasterSecretType, RustlsVerifierAdapter},
    crypto::Certificate,
    crypto_provider::{SecretVec, default_provider},
    endpoint::{Endpoint, EndpointEvent},
    extension::extension_use_srtp::SrtpProtectionProfile,
};
use rtc_shared::TransportProtocol;
use rustls::RootCertStore;
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};

const PROFILE: SrtpProtectionProfile = SrtpProtectionProfile::Srtp_Aead_Aes_128_Gcm;
const EXPORT_LEN: usize = 2 * (16 + 12);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Client,
    Server,
}

/// A fresh, single-handshake identity. Only the public certificate is exposed.
pub struct Identity(Certificate);

impl Identity {
    pub fn generate() -> MediaResult<Self> {
        Self::generate_for("localhost")
    }

    /// Generate a fresh self-signed certificate with a DNS subject alternative name.
    pub fn generate_for(name: &str) -> MediaResult<Self> {
        rustls::pki_types::DnsName::try_from(name)?;
        Ok(Self(Certificate::generate_self_signed(
            vec![name.into()],
            default_provider()?.crypto(),
        )?))
    }

    pub fn certificate_der(&self) -> &[u8] {
        self.0.certificate[0].as_ref()
    }

    /// Use a dedicated, connected, blocking unicast UDP socket. Both peers
    /// must run concurrently and exchange trusted public certificates before
    /// calling this method. The socket's read timeout is temporarily changed.
    /// The client checks server_name against the pinned server certificate.
    /// On success the same socket can carry SRTP. No ongoing DTLS, ICE,
    /// demultiplexing or rekeying is provided. Tested only on loopback.
    /// On failure discard the socket and start over with fresh identities.
    pub fn negotiate(
        self,
        role: Role,
        socket: &UdpSocket,
        server_name: &str,
        peer_der: &[u8],
        deadline: Instant,
    ) -> MediaResult<SrtpKeys> {
        let local = socket.local_addr()?;
        let remote = socket.peer_addr()?;
        rustls::pki_types::DnsName::try_from(server_name)?;
        let ip = remote.ip().to_canonical();
        if ip.is_multicast() || ip.is_unspecified() || ip == Ipv4Addr::BROADCAST || local == remote
        {
            return Err("expected distinct unicast endpoints".into());
        }
        if self.certificate_der() == peer_der {
            return Err("expected distinct DTLS identities".into());
        }

        let mut roots = RootCertStore::empty();
        roots.add(peer_der.into())?;
        let client = role == Role::Client;
        let config = ConfigBuilder::default()
            .with_crypto_provider(default_provider()?)
            .with_certificates(vec![self.0])
            .with_rustls_verifier_adapter(RustlsVerifierAdapter::ring())
            .with_roots_cas(roots.clone())
            .with_client_cas(roots)
            .with_server_name(server_name.into())
            .with_client_auth(ClientAuthType::RequireAndVerifyClientCert)
            .with_extended_master_secret(ExtendedMasterSecretType::Require)
            .with_srtp_protection_profiles(vec![PROFILE])
            .build(client, Some(remote))?;
        let mut endpoint = Endpoint::new(local, TransportProtocol::UDP, None);
        if client {
            endpoint.connect(Instant::now(), remote, Arc::new(config), None)?;
        } else {
            endpoint.set_server_config(Some(Arc::new(config)));
        }

        let previous = socket.read_timeout()?;
        let result = handshake(&mut endpoint, socket, deadline);
        socket.set_read_timeout(previous)?;
        result?;

        let state = endpoint
            .get_connection_state(remote)
            .ok_or("missing DTLS state")?;
        if state.peer_certificates.first().map(Vec::as_slice) != Some(peer_der) {
            return Err("unexpected DTLS peer certificate".into());
        }
        if state.srtp_protection_profile() != PROFILE {
            return Err("unexpected DTLS-SRTP profile".into());
        }
        let material = state.export_keying_material("EXTRACTOR-dtls_srtp", &[], EXPORT_LEN)?;
        if material.len() != EXPORT_LEN {
            return Err("invalid DTLS-SRTP exporter length".into());
        }
        Ok(SrtpKeys { material, role })
    }
}

fn handshake(endpoint: &mut Endpoint, socket: &UdpSocket, deadline: Instant) -> MediaResult<()> {
    let remote = socket.peer_addr()?;
    let mut buffer = vec![0; 65536];
    let mut complete = false;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("DTLS handshake timed out".into());
        }
        // The final flight must be sent even after HandshakeComplete.
        while let Some(packet) = endpoint.poll_transmit() {
            socket.send(&packet.message)?;
        }
        if complete {
            return Ok(());
        }
        let wake = endpoint
            .poll_timeout(&remote)
            .unwrap_or(deadline)
            .min(deadline);
        if wake <= now {
            endpoint.handle_timeout(remote, now)?;
            continue;
        }
        socket.set_read_timeout(Some(wake - now))?;
        let len = match socket.recv(&mut buffer) {
            Ok(len) => len,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let events = endpoint.read(Instant::now(), remote, None, (&buffer[..len]).into());
        if events.is_err() {
            // rtc-dtls can queue a fatal alert even on a failed read.
            while let Some(alert) = endpoint.poll_transmit() {
                let _ = socket.send(&alert.message);
            }
        }
        for event in events? {
            match event {
                EndpointEvent::HandshakeComplete => complete = true,
                _ => return Err("unexpected event during DTLS handshake".into()),
            }
        }
    }
}

/// A single session's exporter, erased on drop. Do not reuse across transports.
pub struct SrtpKeys {
    material: SecretVec,
    role: Role,
}

impl SrtpKeys {
    // RFC 5764 §4.2 orders both keys before both salts, client first.
    // RFC 7714 uses 16-byte keys and 12-byte salts for profile 0x0007.
    fn direction(&self, client: bool) -> SrtpKey<'_> {
        let bytes = self.material.as_ref();
        let (key, salt) = if client {
            (&bytes[..16], &bytes[32..44])
        } else {
            (&bytes[16..32], &bytes[44..56])
        };
        SrtpKey {
            key: key.try_into().expect("fixed key length"),
            salt: salt.try_into().expect("fixed salt length"),
        }
    }

    pub fn local(&self) -> SrtpKey<'_> {
        self.direction(self.role == Role::Client)
    }

    pub fn remote(&self) -> SrtpKey<'_> {
        self.direction(self.role == Role::Server)
    }

    pub fn into_transport(self, config: RtpConfig) -> MediaResult<RtpTransport<SrtpProtection>> {
        RtpTransport::aes128_gcm(config, self.local(), self.remote())
    }
}

/// Establish fresh client and server keys over ephemeral localhost UDP sockets.
/// The pair exchanges public certificates in process before the handshake.
pub fn localhost_pair() -> MediaResult<(SrtpKeys, SrtpKeys)> {
    let ((_, a), (_, b)) = localhost_sockets()?;
    Ok((a, b))
}

/// Retain the negotiated UDP endpoints for subsequent SRTP traffic.
pub fn localhost_sockets() -> MediaResult<((UdpSocket, SrtpKeys), (UdpSocket, SrtpKeys))> {
    let a = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let b = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    a.connect(b.local_addr()?)?;
    b.connect(a.local_addr()?)?;
    let client = Identity::generate()?;
    let server = Identity::generate()?;
    let client_der = client.certificate_der().to_vec();
    let server_der = server.certificate_der().to_vec();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (client_keys, server_keys) = std::thread::scope(|scope| -> MediaResult<_> {
        let worker = std::thread::Builder::new().spawn_scoped(scope, || {
            server.negotiate(Role::Server, &b, "localhost", &client_der, deadline)
        })?;
        let local = client.negotiate(Role::Client, &a, "localhost", &server_der, deadline);
        let remote = worker.join().map_err(|_| "DTLS server worker failed")?;
        Ok((local?, remote?))
    })?;
    Ok(((a, client_keys), (b, server_keys)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exporter_layout_follows_rfc5764() {
        let keys = SrtpKeys {
            material: SecretVec::new((0..56).collect()),
            role: Role::Client,
        };
        assert_eq!(*keys.local().key, std::array::from_fn(|i| i as u8));
        assert_eq!(*keys.remote().key, std::array::from_fn(|i| 16 + i as u8));
        assert_eq!(*keys.local().salt, std::array::from_fn(|i| 32 + i as u8));
        assert_eq!(*keys.remote().salt, std::array::from_fn(|i| 44 + i as u8));
    }
}
