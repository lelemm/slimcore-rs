//! One pair of mono Opus streams per call, owned by the media worker.
//! The sequence is a local, extended packet index. Transport framing,
//! negotiation and authentication belong to the caller.
pub mod call;
pub mod network;
pub mod opening;
use crate::codecs::PacketTime;
use crate::media::{AudioFormat, MediaResult, Microphone, Speaker};
use opus::{Application, Channels, Decoder, Encoder};
use std::{collections::BTreeMap, time::Duration};

pub const MONO: AudioFormat = AudioFormat {
    sample_rate: 48_000,
    channels: 1,
};
pub const FRAME: usize = 480;
const MAX_BYTES: usize = 1275;
const WINDOW: u64 = 16;

pub struct Packet {
    pub index: u64,
    pub bytes: Vec<u8>,
}

pub struct Uplink {
    encoder: Encoder,
    pending: Vec<i16>,
    used: usize,
    index: u64,
}

impl Uplink {
    pub fn new() -> MediaResult<Self> {
        Self::with_duration(PacketTime::Ms10)
    }

    pub fn with_duration(duration: PacketTime) -> MediaResult<Self> {
        Ok(Self {
            encoder: Encoder::new(MONO.sample_rate, Channels::Mono, Application::Voip)?,
            pending: vec![0; duration.samples()],
            used: 0,
            index: 0,
        })
    }

    /// Consume arbitrary capture boundaries. A failed send ends this pump cycle.
    pub fn capture(
        &mut self,
        mic: &mut dyn Microphone,
        timeout: Duration,
        send: impl FnMut(Packet) -> MediaResult<()>,
    ) -> MediaResult<usize> {
        if mic.format() != MONO {
            return Err("expected 48 kHz mono input".into());
        }
        let Some(samples) = mic.read(timeout)? else {
            return Ok(0);
        };
        self.encode(&samples, send)?;
        Ok(samples.len())
    }

    pub fn encode(
        &mut self,
        mut samples: &[i16],
        mut send: impl FnMut(Packet) -> MediaResult<()>,
    ) -> MediaResult<()> {
        while !samples.is_empty() {
            let take = samples.len().min(self.pending.len() - self.used);
            self.pending[self.used..self.used + take].copy_from_slice(&samples[..take]);
            samples = &samples[take..];
            self.used += take;
            if self.used == self.pending.len() {
                self.used = 0;
                let bytes = self.encoder.encode_vec(&self.pending, MAX_BYTES)?;
                let index = self.index;
                self.index += 1;
                send(Packet { index, bytes })?;
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub played: u64,
    pub concealed: u64,
    pub discarded: u64,
    pub resyncs: u64,
}

pub struct Downlink {
    duration: PacketTime,
    tail: Option<[i16; FRAME]>,
    decoder: Decoder,
    packets: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    warmup: u8,
    stats: Stats,
}

impl Downlink {
    pub fn new() -> MediaResult<Self> {
        Self::with_duration(PacketTime::Ms10)
    }

    pub fn with_duration(duration: PacketTime) -> MediaResult<Self> {
        Ok(Self {
            duration,
            tail: None,
            decoder: Decoder::new(MONO.sample_rate, Channels::Mono)?,
            packets: BTreeMap::new(),
            next: None,
            warmup: 3,
            stats: Stats::default(),
        })
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Reorder within a bounded window. A large forward jump starts a fresh timeline.
    pub fn push(&mut self, packet: Packet) -> MediaResult<()> {
        let Packet { index, bytes } = packet;
        if bytes.is_empty()
            || bytes.len() > MAX_BYTES
            || index == u64::MAX
            || self.decoder.get_nb_samples(&bytes)? != self.duration.samples()
        {
            return Err("unexpected Opus packet duration".into());
        }
        let next = self.next.unwrap_or(index);
        if self.packets.contains_key(&index)
            || (index < next
                && (self.warmup == 0
                    || self
                        .packets
                        .last_key_value()
                        .is_some_and(|(&last, _)| last - index >= WINDOW)))
        {
            self.stats.discarded += 1;
            return Ok(());
        }
        if index.saturating_sub(next) >= WINDOW {
            self.decoder.reset_state()?;
            self.tail = None;
            self.stats.discarded += self.packets.len() as u64;
            self.stats.resyncs += 1;
            self.packets.clear();
            self.warmup = 3;
            self.next = Some(index);
        } else {
            self.next = Some(next.min(index));
        }
        self.packets.insert(index, bytes);
        Ok(())
    }

    /// Drive once per 10 ms from the output clock, independently of packet arrivals.
    pub fn render(&mut self) -> MediaResult<[i16; FRAME]> {
        if let Some(tail) = self.tail.take() {
            return Ok(tail);
        }
        let mut pcm = [0; FRAME];
        let Some(index) = self.next else {
            return Ok(pcm);
        };
        if self.warmup > 0 {
            self.warmup -= 1;
            return Ok(pcm);
        }
        self.next = index.checked_add(1);
        let mut decoded = [0; 2 * FRAME];
        let output = &mut decoded[..self.duration.samples()];
        let received = self.packets.remove(&index).is_some_and(|bytes| {
            if self.decoder.decode(&bytes, output, false).is_ok() {
                return true;
            }
            self.stats.discarded += 1;
            false
        });
        if received {
            self.stats.played += 1;
        } else {
            self.decoder.decode(&[], output, false)?;
            self.stats.concealed += 1;
        }
        pcm.copy_from_slice(&output[..FRAME]);
        if self.duration == PacketTime::Ms20 {
            self.tail = Some(decoded[FRAME..].try_into().unwrap());
        }
        Ok(pcm)
    }

    pub fn play(&mut self, speaker: &mut dyn Speaker) -> MediaResult<()> {
        let format = speaker.format();
        if format.sample_rate != MONO.sample_rate || !matches!(format.channels, 1 | 2) {
            return Err("expected 48 kHz mono or stereo output".into());
        }
        let pcm = self.render()?;
        if format.channels == 1 {
            return speaker.write(&pcm);
        }
        let mut stereo = [0; FRAME * 2];
        for (sample, pair) in pcm.iter().zip(stereo.as_chunks_mut::<2>().0) {
            pair.fill(*sample);
        }
        speaker.write(&stereo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_capture_and_playout_with_reordering_loss_and_duplicates() -> MediaResult<()> {
        let mut tx = Uplink::new()?;
        let mut rx = Downlink::new()?;
        let tone: Vec<i16> = (0..FRAME * 12)
            .map(|i| (10000.0 * (i as f32 * 0.0576).sin()) as i16)
            .collect();
        let mut packets = Vec::new();
        for chunk in tone.chunks(137) {
            tx.encode(chunk, |packet| {
                packets.push(packet);
                Ok(())
            })?;
        }
        assert_eq!(packets.len(), 12);
        packets.swap(0, 1);
        let lost = packets.remove(5);
        for packet in packets {
            rx.push(Packet {
                index: packet.index,
                bytes: packet.bytes.clone(),
            })?;
            rx.push(packet)?;
        }
        for _ in 0..3 {
            assert_eq!(rx.render()?, [0; FRAME]);
        }
        let mut decoded = Vec::new();
        for _ in 0..12 {
            decoded.extend(rx.render()?);
        }
        assert!(decoded.iter().any(|v| v.unsigned_abs() > 1000));
        rx.push(lost)?;
        assert_eq!(rx.stats().played, 11);
        assert_eq!(rx.stats().concealed, 1);
        assert_eq!(rx.stats().discarded, 12);
        Ok(())
    }

    #[test]
    fn reject_invalid_duration_and_bound_bursts() -> MediaResult<()> {
        let mut rx = Downlink::new()?;
        let mut tx = Uplink::new()?;
        let bytes = tx.encoder.encode_vec(&[0; FRAME * 2], MAX_BYTES)?;
        assert!(rx.push(Packet { index: 0, bytes }).is_err());
        assert!(
            rx.push(Packet {
                index: 1,
                bytes: vec![]
            })
            .is_err()
        );
        tx.encode(&[0; FRAME * 25], |packet| rx.push(packet))?;
        assert_eq!(rx.stats().resyncs, 1);
        assert_eq!(rx.stats().discarded, WINDOW);
        assert_eq!(rx.packets.len(), 9);
        Ok(())
    }
}

#[cfg(feature = "srtp")]
pub mod session;
