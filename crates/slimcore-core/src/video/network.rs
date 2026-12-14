//! Fixed-header SRTP with ordered RFC 6184 single NAL units and FU-A.
//! Use independent keys and SSRCs for each video stream.
use super::{MAX_BYTES, Packet};
use crate::{
    media::MediaResult,
    voice::network::{PacketProtection, RtpConfig, SrtpKey, SrtpProtection},
};
use std::time::Duration;

const HEADER: usize = 12;
const TAG: usize = 16;
pub const MAX_DATAGRAM: usize = 1200;
const PAYLOAD: usize = MAX_DATAGRAM - HEADER - TAG;
const CLOCK: u64 = 90_000;

// Accept both Annex B start-code lengths. Keep escaped 00 00 03 sequences
// in the payload. A missing header after a delimiter yields an empty NAL.
fn nal_units(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = bytes
        .strip_prefix(&[0, 0, 0, 1])
        .or_else(|| bytes.strip_prefix(&[0, 0, 1]));
    std::iter::from_fn(move || {
        let data = rest.take()?;
        let Some(index) = data.windows(3).position(|w| w == [0, 0, 1]) else {
            return Some(data);
        };
        rest = Some(&data[index + 3..]);
        let unit = &data[..index];
        Some(unit.strip_suffix(&[0]).unwrap_or(unit))
    })
}

pub struct VideoTransport {
    config: RtpConfig,
    crypto: SrtpProtection,
    next_sequence: Option<u16>,
    last_timestamp: Option<u32>,
    ticks: u64,
    frame: Vec<u8>,
    fragment: Option<u8>,
    damaged: bool,
}

impl VideoTransport {
    pub fn new(config: RtpConfig, local: SrtpKey<'_>, remote: SrtpKey<'_>) -> MediaResult<Self> {
        if !(96..=127).contains(&config.payload_type) {
            return Err("expected dynamic video payload type".into());
        }
        Ok(Self {
            config,
            crypto: SrtpProtection::new(config, local, remote)?,
            next_sequence: None,
            last_timestamp: None,
            ticks: 0,
            frame: Vec::new(),
            fragment: None,
            damaged: false,
        })
    }

    /// One Annex B access unit. The marker bit terminates the final NAL.
    pub fn send(
        &mut self,
        packet: &Packet,
        mut emit: impl FnMut(&[u8]) -> MediaResult<()>,
    ) -> MediaResult<()> {
        if packet.bytes.len() > MAX_BYTES {
            return Err("oversize access unit".into());
        }
        let timestamp = self
            .config
            .timestamp
            .wrapping_add((packet.timestamp.as_nanos() * u128::from(CLOCK) / 1_000_000_000) as u32);
        let mut units = nal_units(&packet.bytes).peekable();
        if units.peek().is_none() {
            return Err("missing Annex B start code".into());
        }
        while let Some(nal) = units.next() {
            let Some(&head) = nal.first() else {
                return Err("empty NAL".into());
            };
            if head & 128 != 0 || !(1..=23).contains(&(head & 31)) {
                return Err("unsupported NAL".into());
            }
            let last = units.peek().is_none();
            if nal.len() <= PAYLOAD {
                self.write(timestamp, last, &[], nal, &mut emit)?;
            } else {
                let chunks = nal[1..].chunks(PAYLOAD - 2);
                let count = chunks.len();
                for (i, chunk) in chunks.enumerate() {
                    let end = i + 1 == count;
                    let flags = (u8::from(i == 0) << 7) | (u8::from(end) << 6);
                    self.write(
                        timestamp,
                        last && end,
                        &[(head & 96) | 28, flags | (head & 31)],
                        chunk,
                        &mut emit,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn write(
        &mut self,
        timestamp: u32,
        marker: bool,
        prefix: &[u8],
        data: &[u8],
        emit: &mut impl FnMut(&[u8]) -> MediaResult<()>,
    ) -> MediaResult<()> {
        let mut buf = [0; MAX_DATAGRAM];
        let c = &mut self.config;
        buf[0] = 0x80;
        buf[1] = c.payload_type | (u8::from(marker) << 7);
        buf[2..4].copy_from_slice(&c.sequence.to_be_bytes());
        c.sequence = c.sequence.wrapping_add(1);
        buf[4..8].copy_from_slice(&timestamp.to_be_bytes());
        buf[8..12].copy_from_slice(&c.local_ssrc.to_be_bytes());
        let offset = HEADER + prefix.len();
        buf[HEADER..offset].copy_from_slice(prefix);
        buf[offset..offset + data.len()].copy_from_slice(data);
        let size = self.crypto.protect(&mut buf, offset + data.len())?;
        emit(&buf[..size])
    }

    /// Receive in sequence order. Discard incomplete frames on gaps, resuming
    /// at the next timestamp. Presentation time starts at the first arrival's RTP timestamp.
    pub fn receive(&mut self, data: &[u8]) -> MediaResult<Option<Packet>> {
        Ok(self.receive_timed(data)?.map(|(_, packet)| packet))
    }

    /// Return the authenticated sender RTP timestamp for cross-stream scheduling.
    pub fn receive_timed(&mut self, data: &[u8]) -> MediaResult<Option<(u32, Packet)>> {
        if data.len() > MAX_DATAGRAM {
            return Err("oversize video datagram".into());
        }
        let mut buf = [0; MAX_DATAGRAM];
        buf[..data.len()].copy_from_slice(data);
        let len = self.crypto.unprotect(&mut buf, data.len())?;
        if buf[1] & 127 != self.config.payload_type {
            return Err("unexpected video payload type".into());
        }
        let seq = u16::from_be_bytes([buf[2], buf[3]]);
        let timestamp = u32::from_be_bytes(buf[4..8].try_into().unwrap());
        let delta = timestamp.wrapping_sub(self.last_timestamp.unwrap_or(timestamp));
        if delta > i32::MAX as u32
            || self
                .next_sequence
                .is_some_and(|next| seq.wrapping_sub(next) > i16::MAX as u16)
        {
            return Ok(None);
        }
        if delta != 0 {
            self.frame.clear();
            self.fragment = None;
            self.damaged = false;
            self.ticks += u64::from(delta);
        }
        self.last_timestamp = Some(timestamp);
        if self
            .next_sequence
            .replace(seq.wrapping_add(1))
            .is_some_and(|expected| seq != expected)
        {
            self.damaged = true;
        }
        if self.damaged {
            return Ok(None);
        }
        let marker = buf[1] & 128 != 0;
        if !self.append(&buf[HEADER..len])
            || (marker && self.fragment.is_some())
            || self.frame.len() > MAX_BYTES
        {
            self.damaged = true;
            self.frame.clear();
            return Err("invalid or incomplete H.264 payload".into());
        }
        if !marker {
            return Ok(None);
        }
        self.damaged = true; // No further packets belong to a completed timestamp.
        let relative = Duration::from_secs(self.ticks / CLOCK)
            + Duration::from_nanos((self.ticks % CLOCK) * 1_000_000_000 / CLOCK);
        Ok(Some((
            timestamp,
            Packet {
                timestamp: relative,
                bytes: std::mem::take(&mut self.frame),
            },
        )))
    }

    fn append(&mut self, payload: &[u8]) -> bool {
        let Some(&head) = payload.first() else {
            return false;
        };
        if head & 128 != 0 {
            return false;
        }
        match head & 31 {
            1..=23 if self.fragment.is_none() => {
                self.frame.extend_from_slice(&[0, 0, 0, 1]);
                self.frame.extend_from_slice(payload);
            }
            28 if payload.len() > 2 => {
                let flags = payload[1];
                let kind = flags & 31;
                let nal = (head & 96) | kind;
                if !(1..=23).contains(&kind) || flags & 32 != 0 {
                    return false;
                }
                if flags & 128 != 0 {
                    if self.fragment.is_some() || flags & 64 != 0 {
                        return false;
                    }
                    self.frame.extend_from_slice(&[0, 0, 0, 1, nal]);
                    self.fragment = Some(nal);
                } else if self.fragment != Some(nal) {
                    return false;
                }
                if flags & 64 != 0 {
                    self.fragment = None;
                }
                self.frame.extend_from_slice(&payload[2..]);
            }
            _ => return false,
        }
        true
    }
}

#[test]
fn mixed_start_codes_and_escaped_payload() {
    let bytes = [0, 0, 1, 0x67, 0, 0, 3, 1, 0, 0, 0, 1, 0x68, 0, 0, 1, 0x65];
    let mut units = nal_units(&bytes);
    assert_eq!(units.next(), Some(&bytes[3..8]));
    assert_eq!(units.next(), Some(&bytes[12..13]));
    assert_eq!(units.next(), Some(&bytes[16..]));
    assert_eq!(units.next(), None);
    assert_eq!(nal_units(&[0, 0, 1]).next(), Some(&[][..]));
    assert_eq!(nal_units(&[1, 2, 3]).next(), None);
}
