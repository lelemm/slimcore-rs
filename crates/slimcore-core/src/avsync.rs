//! Presentation scheduling for one pair of RTP streams. Supply sender clock
//! samples from a common timebase, independent of packet arrival times.
//! The caller owns buffering and creates a fresh timeline on clock resets.

use std::time::Duration;

const SECOND: i128 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// 48 kHz RTP clock.
    Audio,
    /// 90 kHz RTP clock.
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Time remaining until the presentation deadline.
    Hold(Duration),
    Present,
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error("no sender anchor for {0:?}")]
    MissingAnchor(Stream),
    #[error("RTP timestamp is exactly half a cycle from the anchor")]
    AmbiguousTimestamp,
    #[error("anchor must advance both clocks at a rate within 1% of nominal")]
    InvalidAnchor,
    #[error("deadline outside the local clock range")]
    OutOfRange,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SkewStats {
    pub samples: u64,
    /// Positive when the video timestamp is later than the audio timestamp.
    pub last_ns: i128,
    pub max_abs_ns: u128,
}

#[derive(Debug)]
struct Anchor {
    rtp: u32,
    sender_ns: i128,
    // Keep the measured ratio exact until converting an individual frame.
    span_ns: i128,
    ticks: i128,
}

impl Anchor {
    fn delta(&self, rtp: u32) -> Result<i128, SyncError> {
        match rtp.wrapping_sub(self.rtp) as i32 {
            i32::MIN => Err(SyncError::AmbiguousTimestamp),
            ticks => Ok(i128::from(ticks)),
        }
    }

    fn map(&self, rtp: u32) -> Result<i128, SyncError> {
        let delta = self.delta(rtp)?;
        // Round to the nearest nanosecond, including frames before the anchor.
        let offset = (delta.abs() * self.span_ns + self.ticks / 2) / self.ticks;
        Ok(self.sender_ns + delta.signum() * offset)
    }
}

#[derive(Debug)]
pub struct Timeline {
    audio: Option<Anchor>,
    video: Option<Anchor>,
    offset_ns: i128,
    max_lateness: Duration,
    stats: SkewStats,
}

impl Timeline {
    /// Map sender_origin to local_origin + latency. Pass local times relative
    /// to the same monotonic epoch to every call to `decide`.
    pub fn new(
        sender_origin: Duration,
        local_origin: Duration,
        latency: Duration,
        max_lateness: Duration,
    ) -> Self {
        Self {
            audio: None,
            video: None,
            offset_ns: local_origin.as_nanos() as i128 + latency.as_nanos() as i128
                - sender_origin.as_nanos() as i128,
            max_lateness,
            stats: SkewStats::default(),
        }
    }

    /// The first anchor uses the nominal rate. Each subsequent pair of
    /// consecutive anchors defines the new rate for that stream. Send updates
    /// less than half an RTP cycle apart. Rejected updates leave state intact.
    pub fn anchor(
        &mut self,
        stream: Stream,
        rtp: u32,
        sender_time: Duration,
    ) -> Result<(), SyncError> {
        let (slot, hz) = match stream {
            Stream::Audio => (&mut self.audio, 48_000),
            Stream::Video => (&mut self.video, 90_000),
        };
        let sender_ns = sender_time.as_nanos() as i128;
        let (span_ns, ticks) = if let Some(previous) = slot {
            let ticks = previous.delta(rtp)?;
            let span_ns = sender_ns - previous.sender_ns;
            let expected = span_ns * hz;
            // Reject discontinuities before they can distort later deadlines.
            if ticks <= 0 || span_ns <= 0 || (ticks * SECOND - expected).abs() * 100 > expected {
                return Err(SyncError::InvalidAnchor);
            }
            (span_ns, ticks)
        } else {
            (SECOND, hz)
        };
        *slot = Some(Anchor {
            rtp,
            sender_ns,
            span_ns,
            ticks,
        });
        Ok(())
    }

    fn sender_ns(&self, stream: Stream, rtp: u32) -> Result<i128, SyncError> {
        match stream {
            Stream::Audio => &self.audio,
            Stream::Video => &self.video,
        }
        .as_ref()
        .ok_or(SyncError::MissingAnchor(stream))?
        .map(rtp)
    }

    /// Local presentation time. Each timestamp must be within half a cycle
    /// of its latest anchor. Reordered frames do not advance either clock.
    pub fn deadline(&self, stream: Stream, rtp: u32) -> Result<Duration, SyncError> {
        let ns = self.sender_ns(stream, rtp)? + self.offset_ns;
        let seconds = u64::try_from(ns.div_euclid(SECOND)).map_err(|_| SyncError::OutOfRange)?;
        Ok(Duration::new(seconds, ns.rem_euclid(SECOND) as u32))
    }

    /// Present from the deadline through the configured lateness limit, inclusive.
    pub fn decide(&self, stream: Stream, rtp: u32, now: Duration) -> Result<Decision, SyncError> {
        let deadline = self.deadline(stream, rtp)?;
        Ok(if now < deadline {
            Decision::Hold(deadline - now)
        } else if now - deadline > self.max_lateness {
            Decision::Drop
        } else {
            Decision::Present
        })
    }

    /// Record video minus audio in nanoseconds for frames selected for
    /// concurrent playout. This measures media skew, excluding device latency.
    pub fn observe_pair(&mut self, audio_rtp: u32, video_rtp: u32) -> Result<i128, SyncError> {
        let skew =
            self.sender_ns(Stream::Video, video_rtp)? - self.sender_ns(Stream::Audio, audio_rtp)?;
        self.stats.samples = self.stats.samples.saturating_add(1);
        self.stats.last_ns = skew;
        self.stats.max_abs_ns = self.stats.max_abs_ns.max(skew.unsigned_abs());
        Ok(skew)
    }

    pub fn stats(&self) -> SkewStats {
        self.stats
    }
}
