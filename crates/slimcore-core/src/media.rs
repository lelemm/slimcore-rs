//! Platform media boundary. Opening a stream confirms its negotiated format.

use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceKind {
    Speaker,
    Microphone,
    Camera,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Available,
    RequiresConsent,
    Denied,
    Unavailable,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Device {
    /// Opaque identifier scoped to the backend's current inventory.
    pub id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub access: Access,
    pub is_default: bool,
}

/// Interleaved signed 16-bit PCM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelFormat {
    Mjpeg,
    I420,
    Nv12,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub frame_rate_num: u32,
    pub frame_rate_den: u32,
    pub pixel_format: PixelFormat,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VideoFrame {
    /// Time since the first frame in this stream.
    pub timestamp: Duration,
    /// One complete MJPEG image or tightly packed planes in format order.
    pub bytes: Vec<u8>,
}

pub type MediaError = Box<dyn std::error::Error + Send + Sync>;
pub type MediaResult<T> = Result<T, MediaError>;

/// Operations run outside the DVC processing loop, on the backend's media worker.
/// A missing selector asks the platform to resolve its current default route.
pub trait MediaBackend {
    fn devices(&self) -> MediaResult<Vec<Device>>;

    fn open_speaker(
        &self,
        device: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Speaker>>;

    fn open_microphone(
        &self,
        device: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Microphone>>;

    fn open_camera(
        &self,
        device: Option<&str>,
        format: VideoFormat,
    ) -> MediaResult<Box<dyn Camera>>;
}

pub trait Speaker {
    fn format(&self) -> AudioFormat;
    /// Queue complete PCM frames in order, or return an error on close.
    fn write(&mut self, samples: &[i16]) -> MediaResult<()>;
}

pub trait Microphone {
    fn format(&self) -> AudioFormat;
    /// Read complete interleaved PCM frames. None means no data within the timeout.
    fn read(&mut self, timeout: Duration) -> MediaResult<Option<Vec<i16>>>;
}

pub trait Camera {
    fn format(&self) -> VideoFormat;
    /// Read one frame. None means no data within the timeout.
    fn read(&mut self, timeout: Duration) -> MediaResult<Option<VideoFrame>>;
}
