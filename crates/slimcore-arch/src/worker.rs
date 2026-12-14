use crate::{format, graph::Graph};
use pipewire::{
    self as pw,
    spa::{buffer::ChunkFlags, param::ParamType, pod::Pod, utils::Direction},
    stream::{Stream, StreamFlags, StreamRc, StreamState},
};
use slimcore_core::media::*;
use std::{
    cell::Cell,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const AUDIO_BLOCK_FRAMES: usize = 480;

pub enum Port {
    Output {
        queue: Receiver<Vec<i16>>,
        pending: std::vec::IntoIter<i16>,
    },
    Input(SyncSender<Vec<i16>>),
    Video {
        queue: SyncSender<VideoFrame>,
        first: Option<Instant>,
    },
}

impl Port {
    fn process(&mut self, stream: &Stream) -> MediaResult<bool> {
        // Buffer's Drop returns it to PipeWire even on an empty or invalid chunk.
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return Ok(false);
        };
        #[cfg(feature = "pipewire-v0_3_49")]
        let requested = buffer.requested();
        #[cfg(not(feature = "pipewire-v0_3_49"))]
        let requested = 0;
        let data = buffer.datas_mut().first_mut().ok_or("missing SPA data")?;
        if let Self::Output { queue, pending } = self {
            let bytes = data.data().ok_or("unmapped speaker buffer")?;
            const FRAME_BYTES: usize = 4;
            let frames = playback_frames(bytes.len() / FRAME_BYTES, requested);
            let size = frames * FRAME_BYTES;
            render(&mut bytes[..size], queue, pending);
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.size_mut() = size as u32;
            *chunk.stride_mut() = FRAME_BYTES as i32;
            return Ok(frames > 0);
        }
        let chunk = data.chunk();
        let size = chunk.size() as usize;
        let offset = chunk.offset() as usize;
        if size == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
            return Ok(false);
        }
        let bytes = data
            .data()
            .ok_or("unmapped capture buffer")?
            .get(offset..offset.saturating_add(size))
            .ok_or("invalid capture bounds")?;
        // Bound latency and memory if the consumer stops reading. Never block the loop.
        match self {
            Self::Input(queue) => {
                if !size.is_multiple_of(2) {
                    return Err("partial microphone sample".into());
                }
                let samples = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|s| i16::from_le_bytes(*s))
                    .collect();
                let _ = queue.try_send(samples);
            }
            Self::Video { queue, first } => {
                if !bytes.starts_with(&[0xff, 0xd8]) {
                    return Ok(false);
                }
                let Some(end) = bytes.windows(2).rposition(|w| w == [0xff, 0xd9]) else {
                    return Ok(false);
                };
                let now = Instant::now();
                let timestamp = now.duration_since(*first.get_or_insert(now));
                let _ = queue.try_send(VideoFrame {
                    timestamp,
                    bytes: bytes[..end + 2].to_vec(),
                });
            }
            Self::Output { .. } => unreachable!(),
        }
        Ok(true)
    }
}

pub struct Worker {
    stop: Sender<()>,
    thread: Option<JoinHandle<MediaResult<()>>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Worker {
    pub fn start(target: Option<&str>, port: Port) -> MediaResult<Self> {
        if target.is_some_and(|s| s.is_empty() || s.contains('\0')) {
            return Err("invalid PipeWire target".into());
        }
        let target = target.map(str::to_owned);
        let (stop, stopped) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("slimcore-pipewire".into())
            .spawn(move || run(target, port, ready, stopped))?;
        let mut worker = Self {
            stop,
            thread: Some(thread),
        };
        match started.recv_timeout(Duration::from_secs(8)) {
            Ok(()) => Ok(worker),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("PipeWire stream negotiation timed out".into())
            }
            Err(_) => Err(worker.failure()),
        }
    }

    pub fn failure(&mut self) -> MediaError {
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(Err(e))) => e,
            _ => "PipeWire stream closed".into(),
        }
    }
}

fn run(
    target: Option<String>,
    mut port: Port,
    ready: Sender<()>,
    stop: Receiver<()>,
) -> MediaResult<()> {
    let graph = Graph::connect()?;
    let (kind, media, category, role, direction) = match port {
        Port::Output { .. } => (
            DeviceKind::Speaker,
            "Audio",
            "Playback",
            "Communication",
            Direction::Output,
        ),
        Port::Input(_) => (
            DeviceKind::Microphone,
            "Audio",
            "Capture",
            "Communication",
            Direction::Input,
        ),
        Port::Video { .. } => (
            DeviceKind::Camera,
            "Video",
            "Capture",
            "Camera",
            Direction::Input,
        ),
    };
    let mut props = pw::properties::properties! {
        "media.type" => media, "media.category" => category, "media.role" => role,
    };
    if kind != DeviceKind::Camera {
        props.insert("node.latency", "480/48000");
    }
    if let Some(name) = target {
        props.insert("target.object", name);
        props.insert("node.dont-fallback", "true");
    }
    let stream = StreamRc::new(graph.core.clone(), &format!("SlimCore {kind:?}"), props)?;
    let error = graph.error.clone();
    let format_error = error.clone();
    let process_error = error.clone();
    // If a route disappears without an error event, release blocked writers.
    let progress = Rc::new(Cell::new(None::<Instant>));
    let last_buffer = progress.clone();
    // No RT_PROCESS flag. All callbacks run on the owning thread in Graph::step.
    let _listener = stream
        .add_local_listener_with_user_data(false)
        .state_changed(move |_, _, _, state| match state {
            StreamState::Error(message) => {
                error.replace(Some(message));
            }
            StreamState::Unconnected => {
                error.replace(Some(format!("{kind:?} disconnected")));
            }
            _ => {}
        })
        .param_changed(move |stream, negotiated, id, param| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            *negotiated = false;
            let Some(pod) = param else { return };
            let result = format::validate(kind, pod).and_then(|_| {
                if kind == DeviceKind::Camera {
                    let bytes = format::serialize(format::buffers())?;
                    stream.update_params(&mut [
                        Pod::from_bytes(&bytes).ok_or("invalid SPA buffers")?
                    ])?;
                }
                Ok(())
            });
            match result {
                Ok(()) => *negotiated = true,
                Err(e) => {
                    format_error.replace(Some(e.to_string()));
                }
            }
        })
        .process(move |stream, negotiated| {
            if !*negotiated {
                return;
            }
            match port.process(stream) {
                Ok(true) => {
                    if last_buffer.replace(Some(Instant::now())).is_none() {
                        let _ = ready.send(());
                    }
                }
                Err(e) => {
                    process_error.replace(Some(e.to_string()));
                }
                _ => {}
            }
        })
        .register()?;
    let bytes = format::serialize(format::offer(kind))?;
    stream.connect(
        direction,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [Pod::from_bytes(&bytes).ok_or("invalid SPA format")?],
    )?;
    while matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        graph.step()?;
        if progress
            .get()
            .is_some_and(|t| t.elapsed() > Duration::from_secs(5))
        {
            return Err(format!("{kind:?} stopped delivering buffers").into());
        }
    }
    Ok(())
}

fn playback_frames(capacity: usize, requested: u64) -> usize {
    let frames = if requested == 0 {
        AUDIO_BLOCK_FRAMES
    } else {
        usize::try_from(requested).unwrap_or(usize::MAX)
    };
    capacity.min(frames)
}

fn render(out: &mut [u8], queue: &Receiver<Vec<i16>>, pending: &mut std::vec::IntoIter<i16>) {
    out.fill(0);
    for pair in out.as_chunks_mut::<2>().0 {
        if pending.len() == 0 {
            let Ok(samples) = queue.try_recv() else {
                break;
            };
            *pending = samples.into_iter();
        }
        pair.copy_from_slice(&pending.next().unwrap_or_default().to_le_bytes());
    }
}

#[test]
fn playback_frames_respects_capacity_and_limits_missing_requests() {
    assert_eq!(playback_frames(0, 0), 0);
    assert_eq!(playback_frames(128, 0), 128);
    assert_eq!(playback_frames(4096, 0), 480);
    assert_eq!(playback_frames(4096, 1024), 1024);
    assert_eq!(playback_frames(128, u64::MAX), 128);
}

#[test]
fn render_preserves_stereo_across_buffers_and_silences_underrun() {
    let (tx, rx) = mpsc::sync_channel(2);
    tx.send(vec![1, -1, 2, -2]).unwrap();
    tx.send(vec![3, -3, 4, -4]).unwrap();
    let mut pending = Default::default();
    let mut bytes = [0xaa; 12];
    render(&mut bytes, &rx, &mut pending);
    assert_eq!(bytes, [1, 0, 255, 255, 2, 0, 254, 255, 3, 0, 253, 255]);
    render(&mut bytes, &rx, &mut pending);
    assert_eq!(bytes, [4, 0, 252, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn reports_failure_when_capture_stops() {
    use crate::Capture;
    let (stop, _rx) = mpsc::channel();
    let (sender, queue) = mpsc::sync_channel::<VideoFrame>(1);
    let worker = Worker {
        stop,
        thread: Some(thread::spawn(move || {
            drop(sender);
            Err("stopped".into())
        })),
    };
    let mut camera = Capture { worker, queue };
    assert_eq!(
        camera.read(Duration::from_secs(1)).unwrap_err().to_string(),
        "stopped"
    );
}
