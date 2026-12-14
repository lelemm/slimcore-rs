//! Schedule decoded video against the viewer's shared audio/video timeline.
use super::DisplayFrame;
use crate::{
    avsync::{Decision, Stream, SyncError, Timeline},
    viewer::FrameSink,
};
use std::time::Duration;

/// Keep at most one decoded frame waiting for its presentation deadline.
/// Create a new playout for each granted stream. Dropping it closes the sink.
pub struct Playout {
    sink: FrameSink,
    pending: Option<(u32, DisplayFrame)>,
}

impl Playout {
    pub fn new(sink: FrameSink) -> Self {
        Self {
            sink,
            pending: None,
        }
    }

    /// Reuse the most recently recycled viewer allocation for the next decode.
    pub fn take_buffer(&self) -> Vec<u8> {
        self.sink.take_buffer()
    }

    /// Submit ordered frames from the decoder, retaining only the newest.
    /// Poll before decoding the next frame to present anything already due.
    pub fn submit(&mut self, rtp: u32, frame: DisplayFrame) {
        self.pending = Some((rtp, frame));
    }

    /// Return the delay until the next poll. The caller owns the timer.
    /// Re-evaluate on clock updates, without blocking the decoder or UI.
    pub fn poll(
        &mut self,
        timeline: &Timeline,
        now: Duration,
    ) -> Result<Option<Duration>, SyncError> {
        let Some((rtp, _)) = self.pending.as_ref() else {
            return Ok(None);
        };
        match timeline.decide(Stream::Video, *rtp, now)? {
            Decision::Hold(delay) => return Ok(Some(delay)),
            Decision::Present => {
                if let Some((_, frame)) = self.pending.take() {
                    self.sink.publish(frame);
                }
            }
            Decision::Drop => self.pending = None,
        }
        Ok(None)
    }
}
