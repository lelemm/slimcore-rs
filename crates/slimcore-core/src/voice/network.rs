//! Portable RTP profile for the local 10 or 20 ms Opus pipeline. Each frame slot
//! consumes one sequence number and 480 or 960 clock ticks, including local losses.
//! Only fixed RTP headers are supported. Negotiation, keys, socket ownership
//! and scheduling stay with the caller. Keep media separate from PIE/DVC.
//! This experimental profile has no verified Teams wire compatibility.
#[cfg(test)]
use super::FRAME;
use super::{MAX_BYTES, MONO, Packet, WINDOW};
use crate::codecs::PacketTime;
use crate::media::MediaResult;
use std::time::Duration;

#[cfg(feature = "srtp")]
mod srtp;
#[cfg(feature = "srtp")]
pub use srtp::{SrtpKey, SrtpProtection};

const HEADER: usize = 12;
/// Includes up to 64 bytes of protection overhead at maximum payload size.
/// Receive into at least MAX_DATAGRAM + 1 bytes to detect UDP truncation.
pub const MAX_DATAGRAM: usize = HEADER + MAX_BYTES + 64;

/// Supply a vetted, session-bound secure media implementation. Protect must
/// encrypt and authenticate. Unprotect must authenticate the full packet,
/// check replay and decrypt before returning success. Both operate in place
/// on the first len bytes and return the new length. No cleartext fallback.
pub trait PacketProtection {
    fn protect(&mut self, buffer: &mut [u8], len: usize) -> MediaResult<usize>;
    fn unprotect(&mut self, buffer: &mut [u8], len: usize) -> MediaResult<usize>;
}

/// Supply negotiated identifiers and randomized outbound starting values.
/// Recreate the transport with fresh protection state on stream changes.
#[derive(Clone, Copy)]
pub struct RtpConfig {
    pub payload_type: u8,
    pub local_ssrc: u32,
    pub remote_ssrc: u32,
    pub sequence: u16,
    pub timestamp: u32,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct NetworkStats {
    pub sent: u64,
    pub received: u64,
    pub reordered: u64,
    pub duplicates: u64,
    pub too_late: u64,
    /// Includes authentication failures and malformed datagrams.
    pub rejected: u64,
    /// Smoothed absolute transit-time variation in 48 kHz clock units.
    pub jitter_ticks: f64,
}

struct Head {
    sequence: u16,
    timestamp: u32,
    index: u64,
    // Bit zero is the head, bit one its predecessor, etc.
    seen: u64,
}

pub struct RtpTransport<P> {
    config: RtpConfig,
    duration: PacketTime,
    protection: P,
    last_sent: Option<u64>,
    head: Option<Head>,
    last_arrival: Option<(Duration, u32)>,
    stats: NetworkStats,
}

fn validate(payload: &[u8], duration: PacketTime) -> MediaResult<()> {
    if payload.is_empty()
        || payload.len() > MAX_BYTES
        || opus::packet::get_nb_samples(payload, MONO.sample_rate)? != duration.samples()
    {
        return Err("unexpected Opus packet duration".into());
    }
    opus::packet::parse(payload)?;
    Ok(())
}

impl<P: PacketProtection> RtpTransport<P> {
    pub fn new(config: RtpConfig, protection: P) -> MediaResult<Self> {
        Self::with_duration(config, protection, PacketTime::Ms10)
    }

    pub fn packet_time(&self) -> PacketTime {
        self.duration
    }

    pub fn with_duration(
        config: RtpConfig,
        protection: P,
        duration: PacketTime,
    ) -> MediaResult<Self> {
        if !(96..=127).contains(&config.payload_type) {
            return Err("expected a dynamic RTP payload type".into());
        }
        Ok(Self {
            config,
            duration,
            protection,
            last_sent: None,
            head: None,
            last_arrival: None,
            stats: NetworkStats::default(),
        })
    }

    pub fn stats(&self) -> NetworkStats {
        self.stats
    }

    /// Produce one protected datagram for the caller's media socket.
    /// Indices must increase even if protection or socket writes fail.
    pub fn send(&mut self, packet: Packet) -> MediaResult<Vec<u8>> {
        validate(&packet.bytes, self.duration)?;
        if let Some(last) = self.last_sent
            && (packet.index <= last || packet.index - last > i16::MAX as u64)
        {
            return Err("invalid outbound frame progression".into());
        }
        let config = self.config;
        let seq = config.sequence.wrapping_add(packet.index as u16);
        let ts = config
            .timestamp
            .wrapping_add((packet.index as u32).wrapping_mul(self.duration.samples() as u32));
        let len = HEADER + packet.bytes.len();
        let mut bytes = vec![0; MAX_DATAGRAM];
        bytes[0] = 0x80;
        bytes[1] = config.payload_type | if self.last_sent.is_none() { 0x80 } else { 0 };
        bytes[2..4].copy_from_slice(&seq.to_be_bytes());
        bytes[4..8].copy_from_slice(&ts.to_be_bytes());
        bytes[8..12].copy_from_slice(&config.local_ssrc.to_be_bytes());
        bytes[HEADER..len].copy_from_slice(&packet.bytes);
        self.last_sent = Some(packet.index);
        let protected = self.protection.protect(&mut bytes, len)?;
        if !(len..=MAX_DATAGRAM).contains(&protected) {
            return Err("invalid protected length".into());
        }
        bytes.truncate(protected);
        self.stats.sent += 1;
        Ok(bytes)
    }

    /// Pass monotonic elapsed time on arrival. Feed accepted packets directly
    /// into Downlink for ordered playout. Duplicates and stale frames yield
    /// None. The first arrival reserves space for earlier frames at startup.
    pub fn receive(&mut self, datagram: &[u8], arrival: Duration) -> MediaResult<Option<Packet>> {
        let result = self.accept(datagram, arrival);
        if result.is_err() {
            self.stats.rejected += 1;
        }
        result
    }

    fn accept(&mut self, datagram: &[u8], arrival: Duration) -> MediaResult<Option<Packet>> {
        if !(HEADER + 1..=MAX_DATAGRAM).contains(&datagram.len()) {
            return Err("invalid datagram length".into());
        }
        let mut bytes = [0; MAX_DATAGRAM];
        bytes[..datagram.len()].copy_from_slice(datagram);
        let len = self.protection.unprotect(&mut bytes, datagram.len())?;
        if !(HEADER + 1..=datagram.len()).contains(&len)
            || bytes[0] != 0x80
            || bytes[1] & 0x7f != self.config.payload_type
            || bytes[8..12] != self.config.remote_ssrc.to_be_bytes()
        {
            return Err("invalid RTP header or unexpected stream".into());
        }
        let sequence = u16::from_be_bytes([bytes[2], bytes[3]]);
        let timestamp = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
        let payload = &bytes[HEADER..len];
        validate(payload, self.duration)?;
        if self.last_arrival.is_some_and(|(last, _)| arrival < last) {
            return Err("arrival clock moved backwards".into());
        }
        let Some(index) = self.track(sequence, timestamp)? else {
            return Ok(None);
        };
        if let Some((last, prev)) = self.last_arrival {
            let elapsed = (arrival - last).as_secs_f64() * f64::from(MONO.sample_rate);
            let media = f64::from(timestamp.wrapping_sub(prev) as i32);
            self.stats.jitter_ticks += ((elapsed - media).abs() - self.stats.jitter_ticks) / 16.0;
        }
        self.last_arrival = Some((arrival, timestamp));
        self.stats.received += 1;
        Ok(Some(Packet {
            index,
            bytes: payload.to_vec(),
        }))
    }

    fn track(&mut self, sequence: u16, timestamp: u32) -> MediaResult<Option<u64>> {
        let Some(head) = &mut self.head else {
            self.head = Some(Head {
                sequence,
                timestamp,
                index: WINDOW - 1,
                seen: 1,
            });
            return Ok(Some(WINDOW - 1));
        };
        // Interpret the nearest sequence cycle. Reject ambiguous half-turns
        // and require the timestamp to agree before moving the receive window.
        let delta = sequence.wrapping_sub(head.sequence) as i16;
        if delta == i16::MIN
            || timestamp
                != head
                    .timestamp
                    .wrapping_add_signed(i32::from(delta) * self.duration.samples() as i32)
        {
            return Err("inconsistent RTP timeline".into());
        }
        if delta > 0 {
            head.index = head
                .index
                .checked_add(delta as u64)
                .ok_or("frame index overflow")?;
            head.seen = head.seen.checked_shl(delta as u32).unwrap_or(0) | 1;
            head.sequence = sequence;
            head.timestamp = timestamp;
            return Ok(Some(head.index));
        }
        let age = u64::from(delta.unsigned_abs());
        if age >= WINDOW {
            self.stats.too_late += 1;
            return Ok(None);
        }
        if head.seen & (1 << age) != 0 {
            self.stats.duplicates += 1;
            return Ok(None);
        }
        head.seen |= 1 << age;
        self.stats.reordered += 1;
        Ok(Some(head.index - age))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{Downlink, Uplink};
    use std::net::UdpSocket;

    // Test-only sentinel to exercise buffer growth and rejection. No security.
    struct Fixture;
    impl PacketProtection for Fixture {
        fn protect(&mut self, bytes: &mut [u8], len: usize) -> MediaResult<usize> {
            bytes[len] = 0xaa;
            Ok(len + 1)
        }
        fn unprotect(&mut self, bytes: &mut [u8], len: usize) -> MediaResult<usize> {
            if bytes[len - 1] != 0xaa {
                return Err("test rejection".into());
            }
            Ok(len - 1)
        }
    }
    const CONFIG: RtpConfig = RtpConfig {
        payload_type: 111,
        local_ssrc: 0x11223344,
        remote_ssrc: 0x55667788,
        sequence: u16::MAX,
        timestamp: u32::MAX - 479,
    };
    fn receiver() -> MediaResult<RtpTransport<Fixture>> {
        RtpTransport::new(
            RtpConfig {
                local_ssrc: CONFIG.remote_ssrc,
                remote_ssrc: CONFIG.local_ssrc,
                ..CONFIG
            },
            Fixture,
        )
    }

    fn tone() -> MediaResult<Vec<Vec<u8>>> {
        let mut tx = RtpTransport::new(CONFIG, Fixture)?;
        let mut frames = Vec::new();
        let samples: Vec<_> = (0..FRAME * 5)
            .map(|i| (9000.0 * (i as f32 * 0.06).sin()) as i16)
            .collect();
        Uplink::new()?.encode(&samples, |p| {
            frames.push(tx.send(p)?);
            Ok(())
        })?;
        assert_eq!(tx.stats().sent, 5);
        Ok(frames)
    }

    fn sockets() -> MediaResult<(UdpSocket, UdpSocket)> {
        let a = UdpSocket::bind("127.0.0.1:0")?;
        let b = UdpSocket::bind("127.0.0.1:0")?;
        a.connect(b.local_addr()?)?;
        b.connect(a.local_addr()?)?;
        a.set_read_timeout(Some(Duration::from_secs(2)))?;
        b.set_read_timeout(Some(Duration::from_secs(2)))?;
        Ok((a, b))
    }

    #[test]
    #[cfg(feature = "srtp")]
    fn srtp_loopback_authenticates_both_directions_and_rejects_replay() -> MediaResult<()> {
        let (a, b) = sockets()?;
        let key_a = || SrtpKey {
            key: &[1; 16],
            salt: &[2; 12],
        };
        let key_b = || SrtpKey {
            key: &[3; 16],
            salt: &[4; 12],
        };
        let peer = RtpConfig {
            local_ssrc: CONFIG.remote_ssrc,
            remote_ssrc: CONFIG.local_ssrc,
            ..CONFIG
        };
        assert!(RtpTransport::aes128_gcm(CONFIG, key_a(), key_a()).is_err());
        let mut alice = RtpTransport::aes128_gcm(CONFIG, key_a(), key_b())?;
        let mut bob = RtpTransport::aes128_gcm(peer, key_b(), key_a())?;
        let mut buffer = [0; MAX_DATAGRAM + 1];
        for (i, frame) in tone()?.iter().enumerate() {
            let arrival = Duration::from_millis(i as u64 * 10);
            let payload = &frame[HEADER..frame.len() - 1];
            let packet = || Packet {
                index: i as u64,
                bytes: payload.to_vec(),
            };
            let wire = alice.send(packet())?;
            assert_eq!(wire.len(), HEADER + payload.len() + 16);
            assert_ne!(&wire[HEADER..HEADER + payload.len()], payload);
            for offset in [1, HEADER, wire.len() - 1] {
                let mut corrupted = wire.clone();
                corrupted[offset] ^= 0x80;
                a.send(&corrupted)?;
                let n = b.recv(&mut buffer)?;
                assert!(bob.receive(&buffer[..n], arrival).is_err());
            }
            a.send(&wire)?;
            let n = b.recv(&mut buffer)?;
            assert_eq!(bob.receive(&buffer[..n], arrival)?.unwrap().bytes, payload);
            a.send(&wire)?;
            let n = b.recv(&mut buffer)?;
            assert!(bob.receive(&buffer[..n], arrival).is_err());

            b.send(&bob.send(packet())?)?;
            let n = a.recv(&mut buffer)?;
            assert_eq!(
                alice.receive(&buffer[..n], arrival)?.unwrap().bytes,
                payload
            );
        }
        assert_eq!(bob.stats().received, 5);
        assert_eq!(bob.stats().rejected, 20);
        assert_eq!(bob.stats().duplicates, 0);
        Ok(())
    }

    #[test]
    fn udp_loopback_reorders_across_both_wraps_and_conceals_loss() -> MediaResult<()> {
        let frames = tone()?;
        assert_eq!(
            frames[0][..HEADER],
            [
                0x80, 0xef, 0xff, 0xff, 0xff, 0xff, 0xfe, 0x20, 0x11, 0x22, 0x33, 0x44
            ]
        );
        assert_eq!(frames[1][..8], [0x80, 111, 0, 0, 0, 0, 0, 0]);
        let (a, b) = sockets()?;
        let mut rx = receiver()?;
        let mut down = Downlink::new()?;
        let mut buf = [0; MAX_DATAGRAM + 1];
        for (i, n) in [1, 0, 1, 3, 4].into_iter().enumerate() {
            assert_eq!(a.send(&frames[n])?, frames[n].len());
            let len = b.recv(&mut buf)?;
            if let Some(p) = rx.receive(&buf[..len], Duration::from_millis(i as u64 * 10))? {
                assert_eq!(p.index, WINDOW - 2 + n as u64);
                down.push(p)?;
            }
        }
        assert_eq!(rx.stats().reordered, 1);
        assert_eq!(rx.stats().duplicates, 1);
        assert_eq!(rx.stats().received, 4);
        let mut audible = false;
        for _ in 0..8 {
            audible |= down.render()?.iter().any(|s| s.unsigned_abs() > 500);
        }
        assert!(audible);
        assert_eq!(down.stats().played, 4);
        assert_eq!(down.stats().concealed, 1);
        Ok(())
    }

    #[test]
    fn invalid_datagrams_do_not_move_clock_or_window() -> MediaResult<()> {
        let frames = tone()?;
        let mut rx = receiver()?;
        rx.receive(&frames[0], Duration::ZERO)?;
        for offset in [0, 1, 2, 4, 8, frames[1].len() - 1] {
            let mut bad = frames[1].clone();
            bad[offset] ^= 1;
            assert!(rx.receive(&bad, Duration::from_secs(1)).is_err());
        }
        for bad in [&[][..], &[0; MAX_DATAGRAM + 1], &[0xaa; HEADER + 1]] {
            assert!(rx.receive(bad, Duration::ZERO).is_err());
        }
        assert_eq!(rx.stats().rejected, 9);
        assert!(rx.receive(&frames[1], Duration::from_millis(15))?.is_some());
        assert_eq!(rx.stats().jitter_ticks, 15.0);
        assert!(rx.receive(&frames[2], Duration::ZERO).is_err());
        assert!(rx.receive(&frames[2], Duration::from_millis(25))?.is_some());
        assert_eq!(rx.stats().jitter_ticks, 14.0625);
        Ok(())
    }

    #[test]
    fn invalid_protection_lengths_fail_closed() -> MediaResult<()> {
        struct Broken;
        impl PacketProtection for Broken {
            fn protect(&mut self, _: &mut [u8], _: usize) -> MediaResult<usize> {
                Ok(usize::MAX)
            }
            fn unprotect(&mut self, _: &mut [u8], _: usize) -> MediaResult<usize> {
                Ok(usize::MAX)
            }
        }
        let frame = &tone()?[0];
        let mut transport = RtpTransport::new(CONFIG, Broken)?;
        let packet = || Packet {
            index: 0,
            bytes: frame[HEADER..frame.len() - 1].to_vec(),
        };
        assert!(transport.send(packet()).is_err());
        assert_eq!(transport.last_sent, Some(0));
        assert_eq!(transport.stats().sent, 0);
        assert!(transport.receive(frame, Duration::ZERO).is_err());
        assert!(transport.head.is_none());
        Ok(())
    }

    #[test]
    fn bound_payloads_and_history() -> MediaResult<()> {
        let mut tx = RtpTransport::new(CONFIG, Fixture)?;
        let mut rx = receiver()?;
        for bytes in [vec![], vec![0; MAX_BYTES + 1], vec![0xf8, 0xff, 0xfe]] {
            assert!(tx.send(Packet { index: 0, bytes }).is_err());
        }
        let frame = &tone()?[0];
        let packet = |index| Packet {
            index,
            bytes: frame[HEADER..frame.len() - 1].to_vec(),
        };
        let first = tx.send(packet(0))?;
        assert!(tx.send(packet(0)).is_err());
        assert!(tx.send(packet(32768)).is_err());
        let next = tx.send(packet(1))?;
        let jump = tx.send(packet(100))?;
        rx.receive(&first, Duration::ZERO)?;
        assert!(rx.receive(&jump, Duration::from_secs(1))?.is_some());
        assert!(rx.receive(&next, Duration::from_secs(1))?.is_none());
        assert_eq!(rx.stats().too_late, 1);
        Ok(())
    }
}
