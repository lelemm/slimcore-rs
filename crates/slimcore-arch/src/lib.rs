//! Native PipeWire streams for the user's desktop session.
#![cfg(target_os = "linux")]

mod default_route;
pub use default_route::DefaultRouteBackend;
mod format;
mod graph;
mod worker;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};
use worker::{Port, Worker};

use slimcore_core::media::*;

pub const SPEAKER: AudioFormat = AudioFormat {
    sample_rate: 48000,
    channels: 2,
};
pub const MIC: AudioFormat = AudioFormat {
    sample_rate: 48000,
    channels: 1,
};
pub const CAMERA: VideoFormat = VideoFormat {
    width: 1280,
    height: 720,
    frame_rate_num: 30,
    frame_rate_den: 1,
    pixel_format: PixelFormat::Mjpeg,
};

pub struct PipeWireBackend;

struct Playback {
    worker: Worker,
    queue: SyncSender<Vec<i16>>,
}
struct Capture<T> {
    worker: Worker,
    queue: Receiver<T>,
}

impl MediaBackend for PipeWireBackend {
    fn devices(&self) -> MediaResult<Vec<Device>> {
        graph::Graph::connect()?.devices()
    }

    fn open_speaker(
        &self,
        device: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Speaker>> {
        if format != SPEAKER {
            return Err("speaker requires stereo PCM at 48 kHz".into());
        }
        let (queue, rx) = mpsc::sync_channel(8);
        let worker = Worker::start(
            device,
            Port::Output {
                queue: rx,
                pending: Default::default(),
            },
        )?;
        Ok(Box::new(Playback { worker, queue }))
    }

    fn open_microphone(
        &self,
        device: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Microphone>> {
        if format != MIC {
            return Err("microphone requires mono PCM at 48 kHz".into());
        }
        let (tx, queue) = mpsc::sync_channel(8);
        let worker = Worker::start(device, Port::Input(tx))?;
        Ok(Box::new(Capture { worker, queue }))
    }

    fn open_camera(
        &self,
        device: Option<&str>,
        format: VideoFormat,
    ) -> MediaResult<Box<dyn Camera>> {
        if format != CAMERA {
            return Err("camera requires MJPEG 1280x720 at 30 fps".into());
        }
        let (tx, queue) = mpsc::sync_channel(3);
        let worker = Worker::start(
            device,
            Port::Video {
                queue: tx,
                first: None,
            },
        )?;
        Ok(Box::new(Capture { worker, queue }))
    }
}

impl Speaker for Playback {
    fn format(&self) -> AudioFormat {
        SPEAKER
    }
    fn write(&mut self, samples: &[i16]) -> MediaResult<()> {
        if !samples.len().is_multiple_of(2) {
            return Err("partial stereo frame".into());
        }
        for block in samples.chunks(960) {
            self.queue
                .send(block.to_vec())
                .map_err(|_| self.worker.failure())?;
        }
        Ok(())
    }
}

impl<T> Capture<T> {
    fn receive(&mut self, timeout: Duration) -> MediaResult<Option<T>> {
        match self.queue.recv_timeout(timeout) {
            Ok(value) => Ok(Some(value)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(_) => Err(self.worker.failure()),
        }
    }
}
impl Microphone for Capture<Vec<i16>> {
    fn format(&self) -> AudioFormat {
        MIC
    }
    fn read(&mut self, timeout: Duration) -> MediaResult<Option<Vec<i16>>> {
        self.receive(timeout)
    }
}
impl Camera for Capture<VideoFrame> {
    fn format(&self) -> VideoFormat {
        CAMERA
    }
    fn read(&mut self, timeout: Duration) -> MediaResult<Option<VideoFrame>> {
        self.receive(timeout)
    }
}

#[test]
fn rejects_unsupported_formats_before_accessing_devices() {
    let backend = PipeWireBackend;
    assert!(backend.open_speaker(None, MIC).is_err());
    assert!(backend.open_microphone(None, SPEAKER).is_err());
    assert!(
        backend
            .open_camera(
                None,
                VideoFormat {
                    pixel_format: PixelFormat::Nv12,
                    ..CAMERA
                }
            )
            .is_err()
    );
    assert!(backend.open_microphone(Some("bad\0name"), MIC).is_err());
}
