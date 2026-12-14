//! Synchronous video on a media worker. One ordered Baseline H.264 Annex B
//! access unit per packet, with no B frames or application-side frame queue.
//! Create a fresh pair for each stream. Loss recovery,
//! orientation and presentation belong to the caller.

#[cfg(feature = "srtp")]
pub mod network;
pub mod playout;

#[cfg(feature = "video")]
mod bundled;
#[cfg(feature = "video")]
pub use bundled::{Downlink, Uplink};

use crate::media::{MediaResult, VideoFrame};
use std::time::Duration;

#[cfg(any(feature = "video", feature = "srtp"))]
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// One complete access unit. Timestamp is relative to stream start.
pub struct Packet {
    pub timestamp: Duration,
    pub bytes: Vec<u8>,
}

pub use crate::viewer::DisplayFrame;

/// A per-stream encoder configured for the camera's negotiated format.
pub trait Encoder {
    /// Return one access unit with the capture timestamp, or None for a skipped frame.
    fn encode(&mut self, frame: VideoFrame) -> MediaResult<Option<Packet>>;
}

/// A per-stream decoder for ordered access units without frame reordering.
pub trait Decoder {
    /// Return a tightly packed RGBA8 picture or None if there is no output.
    /// The supplied buffer may be empty. Overwrite every pixel when reusing it.
    fn decode_into(&mut self, packet: Packet, rgba: Vec<u8>) -> MediaResult<Option<DisplayFrame>>;

    /// Decode without a recycled viewer buffer.
    fn decode(&mut self, packet: Packet) -> MediaResult<Option<DisplayFrame>> {
        self.decode_into(packet, Vec::new())
    }
}
