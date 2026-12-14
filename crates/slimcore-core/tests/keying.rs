#![cfg(feature = "keying")]

use slimcore_core::{
    keying::{Identity, Role, SrtpKeys, localhost_pair},
    media::MediaResult,
    voice::{FRAME, Uplink, network::RtpConfig},
};
use std::{
    net::UdpSocket,
    time::{Duration, Instant},
};

#[test]
fn fresh_directional_keys() -> MediaResult<()> {
    let (client, server) = localhost_pair()?;
    // Never print exporter bytes on assertion failure.
    assert!(client.local().key == server.remote().key);
    assert!(client.local().salt == server.remote().salt);
    assert!(client.remote().key == server.local().key);
    assert!(client.remote().salt == server.local().salt);
    assert!(client.local().key != client.remote().key);
    assert!(client.local().salt != client.remote().salt);
    let (fresh, _) = localhost_pair()?;
    assert!(client.local().key != fresh.local().key);

    Ok(())
}

#[test]
fn reuse_negotiated_sockets_for_bidirectional_srtp() -> MediaResult<()> {
    let (a, b) = sockets()?;
    let timeout = Some(Duration::from_secs(2));
    a.set_read_timeout(timeout)?;
    b.set_read_timeout(timeout)?;
    let (client, server) = negotiate(&a, &b, None, "media.test")?;
    assert_eq!(a.read_timeout()?, timeout);
    assert_eq!(b.read_timeout()?, timeout);
    let config = RtpConfig {
        payload_type: 111,
        local_ssrc: 10,
        remote_ssrc: 20,
        sequence: 1024,
        timestamp: 8192,
    };
    let mut tx = client?.into_transport(config)?;
    let mut rx = server?.into_transport(RtpConfig {
        local_ssrc: config.remote_ssrc,
        remote_ssrc: config.local_ssrc,
        ..config
    })?;
    Uplink::new()?.encode(&[0; FRAME], |packet| {
        let expected = packet.bytes.clone();
        let wire = tx.send(packet)?;
        a.send(&wire)?;
        let mut buf = [0; 2048];
        let n = b.recv(&mut buf)?;
        let received = rx.receive(&buf[..n], Duration::ZERO)?.unwrap();
        assert_eq!(received.bytes, expected);
        assert!(rx.receive(&wire, Duration::ZERO).is_err());
        let reply = rx.send(received)?;
        b.send(&reply)?;
        let n = a.recv(&mut buf)?;
        assert_eq!(
            tx.receive(&buf[..n], Duration::ZERO)?.unwrap().bytes,
            expected
        );
        Ok(())
    })?;
    Ok(())
}

#[test]
fn unexpected_certificate_or_name_blocks_export() -> MediaResult<()> {
    for (wrong_role, name) in [
        (Some(Role::Server), "media.test"),
        (Some(Role::Client), "media.test"),
        (None, "unexpected.invalid"),
    ] {
        let (a, b) = sockets()?;
        let (client, server) = negotiate(&a, &b, wrong_role, name)?;
        let client_error = client.err().expect("client must not export keys");
        let server_error = server.err().expect("server must not export keys");
        let verifier_error = match wrong_role {
            Some(Role::Client) => server_error,
            _ => client_error,
        };
        assert_ne!(verifier_error.to_string(), "DTLS handshake timed out");
        assert_eq!(a.read_timeout()?, None);
        assert_eq!(b.read_timeout()?, None);
    }
    Ok(())
}

fn sockets() -> MediaResult<(UdpSocket, UdpSocket)> {
    let a = UdpSocket::bind("127.0.0.1:0")?;
    let b = UdpSocket::bind("127.0.0.1:0")?;
    a.connect(b.local_addr()?)?;
    b.connect(a.local_addr()?)?;
    Ok((a, b))
}

fn negotiate(
    a: &UdpSocket,
    b: &UdpSocket,
    wrong_role: Option<Role>,
    name: &str,
) -> MediaResult<(MediaResult<SrtpKeys>, MediaResult<SrtpKeys>)> {
    let client = Identity::generate()?;
    let server = Identity::generate_for("media.test")?;
    let mut client_der = client.certificate_der().to_vec();
    let mut server_der = server.certificate_der().to_vec();
    match wrong_role {
        Some(Role::Client) => client_der = Identity::generate()?.certificate_der().to_vec(),
        Some(Role::Server) => {
            server_der = Identity::generate_for("media.test")?
                .certificate_der()
                .to_vec()
        }
        None => (),
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| server.negotiate(Role::Server, b, name, &client_der, deadline));
        let local = client.negotiate(Role::Client, a, name, &server_der, deadline);
        Ok((local, worker.join().unwrap()))
    })
}
