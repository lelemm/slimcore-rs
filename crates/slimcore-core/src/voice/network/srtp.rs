use super::{HEADER, MediaResult, PacketProtection, RtpConfig, RtpTransport};
use rtc_srtp::{
    context::Context,
    crypto::{RTCCryptoProvider, providers::RingProvider},
    option::srtp_replay_protection,
    protection_profile::ProtectionProfile,
};

/// One direction's negotiated SRTP_AEAD_AES_128_GCM master material.
/// The caller owns key establishment, storage, lifetime limits and erasure.
pub struct SrtpKey<'a> {
    pub key: &'a [u8; 16],
    pub salt: &'a [u8; 12],
}

/// Separate inbound and outbound contexts for a single negotiated SSRC pair.
pub struct SrtpProtection {
    outbound: Context,
    inbound: Context,
    remote_ssrc: u32,
}

impl RtpTransport<SrtpProtection> {
    /// Start a fresh session at rollover counter zero. Supply distinct,
    /// freshly negotiated direction keys. Never reuse a key on restart.
    /// Both peers must agree on this profile before constructing the transport.
    pub fn aes128_gcm(
        config: RtpConfig,
        local: SrtpKey<'_>,
        remote: SrtpKey<'_>,
    ) -> MediaResult<Self> {
        Self::aes128_gcm_for(config, local, remote, super::PacketTime::Ms10)
    }

    /// Like aes128_gcm with an explicitly negotiated duration.
    pub fn aes128_gcm_for(
        config: RtpConfig,
        local: SrtpKey<'_>,
        remote: SrtpKey<'_>,
        duration: super::PacketTime,
    ) -> MediaResult<Self> {
        Self::with_duration(
            config,
            SrtpProtection::new(config, local, remote)?,
            duration,
        )
    }
}

impl SrtpProtection {
    pub(crate) fn new(
        config: RtpConfig,
        local: SrtpKey<'_>,
        remote: SrtpKey<'_>,
    ) -> MediaResult<Self> {
        if local.key == remote.key {
            return Err("expected distinct SRTP direction keys".into());
        }
        let provider = RingProvider::new();
        let context = |material: SrtpKey<'_>| {
            Context::new(
                material.key,
                material.salt,
                ProtectionProfile::AeadAes128Gcm,
                Some(srtp_replay_protection(64)),
                None,
                provider.crypto(),
            )
        };
        Ok(Self {
            outbound: context(local)?,
            inbound: context(remote)?,
            remote_ssrc: config.remote_ssrc,
        })
    }
}

impl PacketProtection for SrtpProtection {
    fn protect(&mut self, buffer: &mut [u8], len: usize) -> MediaResult<usize> {
        let input = buffer.get(..len).ok_or("invalid RTP length")?;
        let protected = self.outbound.encrypt_rtp(input)?;
        buffer
            .get_mut(..protected.len())
            .ok_or("insufficient SRTP capacity")?
            .copy_from_slice(&protected);
        Ok(protected.len())
    }

    fn unprotect(&mut self, buffer: &mut [u8], len: usize) -> MediaResult<usize> {
        let input = buffer.get(..len).ok_or("invalid SRTP length")?;
        // Filter unsupported headers and keep the context bounded to one SSRC.
        // Authentication below still covers this untrusted routing information.
        if input.len() <= HEADER + 16
            || input[0] != 0x80
            || input[8..12] != self.remote_ssrc.to_be_bytes()
        {
            return Err("unexpected SRTP packet".into());
        }
        let plaintext = self
            .inbound
            .decrypt_rtp(input)
            .map_err(|_| "SRTP packet rejected")?;
        buffer[..plaintext.len()].copy_from_slice(&plaintext);
        Ok(plaintext.len())
    }
}
