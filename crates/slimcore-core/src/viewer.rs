//! Local presentation of one decoded video stream per surface. The viewer
//! owns the texture and polls once per paint. No pixels go over control links.

use std::{
    sync::{Arc, Mutex, TryLockError, Weak},
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 1920 * 1080 * 4;

/// Tightly packed RGBA8, top row first, in source orientation.
pub struct DisplayFrame {
    pub timestamp: Duration,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Apply immediately on the render thread. A frame replaces the entire
/// texture, including any previous dimensions. Clear releases the texture.
pub enum Presentation {
    Frame(DisplayFrame),
    Clear,
}

/// Render-side handle. Drop with the surface to disconnect all workers.
pub struct Viewer {
    shared: Arc<Shared>,
    newest: Option<u64>,
}

/// Move this handle to the decoder worker. Dropping it ends its generation.
pub struct FrameSink {
    shared: Weak<Shared>,
    generation: u64,
}

struct Shared {
    state: Mutex<State>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct State {
    active: Option<u64>,
    last: Option<Duration>,
    pending: Option<(u64, Instant, Presentation)>,
    spare: Vec<u8>,
}

impl State {
    fn clear(&mut self, generation: u64) {
        self.pending = Some((generation, Instant::now(), Presentation::Clear));
        self.spare = Vec::new();
        self.last = None;
    }

    fn recycle(&mut self, mut rgba: Vec<u8>) {
        if rgba.capacity() <= MAX_BYTES {
            rgba.clear();
            self.spare = rgba;
        }
    }
}

impl Shared {
    // Coalesce changes until the UI drains the slot. Run user code only
    // after unlocking, so the UI can immediately take the presentation.
    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state.lock().unwrap();
        let was_empty = state.pending.is_none();
        let result = change(&mut state);
        let wake = was_empty && state.pending.is_some();
        drop(state);
        if wake {
            (self.wake)();
        }
        result
    }

    fn stop(&self, generation: u64) -> bool {
        self.update(|state| {
            if state.active != Some(generation) {
                return false;
            }
            state.active = None;
            state.clear(generation);
            true
        })
    }
}

impl Viewer {
    /// Supply a nonblocking request that schedules a future paint on the UI
    /// thread. It must never paint inline and must be safe on either thread,
    /// including during worker shutdown. A scheduled wake can arrive late.
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::default(),
                wake,
            }),
            newest: None,
        }
    }

    /// Use a strictly increasing generation per stream start, even after stop.
    /// Replacement clears the old surface unless a fresh frame arrives first.
    pub fn start(&mut self, generation: u64) -> Option<FrameSink> {
        if self.newest.is_some_and(|last| generation <= last) {
            return None;
        }
        self.newest = Some(generation);
        self.shared.update(|state| {
            if state.active.replace(generation).is_some() || state.pending.is_some() {
                state.clear(generation);
            }
        });
        Some(FrameSink {
            shared: Arc::downgrade(&self.shared),
            generation,
        })
    }

    /// Revoke a worker immediately and discard any queued image.
    /// Returns false if this generation is no longer active.
    pub fn stop(&mut self, generation: u64) -> bool {
        self.shared.stop(generation)
    }

    /// None means keep displaying the current image. Like [`Self::take_timed`],
    /// this schedules a retry if the worker is busy.
    pub fn take(&mut self) -> Option<Presentation> {
        self.take_timed().map(|(_, _, change)| change)
    }

    /// Like [`Self::take`], including the generation and local time at which
    /// the change entered the slot. This time is independent of media time.
    /// On contention return None and request another paint without waiting.
    pub fn take_timed(&mut self) -> Option<(u64, Instant, Presentation)> {
        match self.shared.state.try_lock() {
            Ok(mut state) => state.pending.take(),
            Err(TryLockError::WouldBlock) => {
                // A pending frame may have consumed its wake already. Worker
                // updates coalesce until we drain it, so arrange our own retry.
                (self.shared.wake)();
                None
            }
            Err(TryLockError::Poisoned(error)) => panic!("{error}"),
        }
    }

    /// Return the frame allocation after upload. Retain at most one spare
    /// (up to 1920 × 1080 × 4 bytes) for the same active stream. On
    /// contention discard the allocation without waiting for the worker.
    pub fn recycle(&mut self, generation: u64, rgba: Vec<u8>) {
        if let Ok(mut state) = self.shared.state.try_lock()
            && state.active == Some(generation)
        {
            state.recycle(rgba);
        }
    }
}

impl FrameSink {
    /// Obtain empty storage for decoding. Capacity is zero when no spare
    /// is available. Overwrite all pixels before publishing.
    pub fn take_buffer(&self) -> Vec<u8> {
        let Some(shared) = self.shared.upgrade() else {
            return Vec::new();
        };
        let mut state = shared.state.lock().unwrap();
        if state.active == Some(self.generation) {
            std::mem::take(&mut state.spare)
        } else {
            Vec::new()
        }
    }

    /// Move a tightly packed RGBA8 frame into the single pending slot.
    /// Dimensions range from 16 × 16 to 1920 × 1080 or portrait. The
    /// allocation has byte alignment even though each pixel is four bytes.
    /// Returns false for invalid frames, non-increasing timestamps, or
    /// inactive streams. Acceptance does not guarantee eventual display.
    pub fn publish(&self, frame: DisplayFrame) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        let (w, h) = (frame.width, frame.height);
        // Bound retained storage even for caller-constructed DisplayFrames.
        if w.min(h) < 16
            || w.max(h) > 1920
            || w.min(h) > 1080
            || frame.rgba.len() != (w * h * 4) as usize
            || frame.rgba.capacity() > MAX_BYTES
        {
            return false;
        }
        shared.update(|state| {
            if state.active != Some(self.generation)
                || state.last.is_some_and(|last| frame.timestamp <= last)
            {
                return false;
            }
            state.last = Some(frame.timestamp);
            let next = (self.generation, Instant::now(), Presentation::Frame(frame));
            if let Some((_, _, Presentation::Frame(skipped))) = state.pending.replace(next) {
                state.recycle(skipped.rgba);
            }
            true
        })
    }
}

impl Drop for FrameSink {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.stop(self.generation);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    #[test]
    fn busy_worker_does_not_block_paint_or_strand_a_pending_change() {
        let (wake, paints) = mpsc::channel();
        let mut viewer = Viewer::new(Arc::new(move || wake.send(()).unwrap()));
        let sink = viewer.start(1).unwrap();
        let image = || DisplayFrame {
            timestamp: Duration::ZERO,
            width: 16,
            height: 16,
            rgba: vec![0; 16 * 16 * 4],
        };
        assert!(sink.publish(image()));
        assert!(paints.try_recv().is_ok());

        let shared = viewer.shared.clone();
        let (locked, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _guard = shared.state.lock().unwrap();
            locked.send(()).unwrap();
            // A blocking regression must fail the test instead of hanging it.
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        ready.recv().unwrap();
        assert!(viewer.take_timed().is_none());
        viewer.recycle(1, image().rgba);
        release.send(()).unwrap();
        worker.join().unwrap();

        assert_eq!(sink.take_buffer().capacity(), 0);
        assert!(paints.try_recv().is_ok());
        assert!(matches!(viewer.take(), Some(Presentation::Frame(_))));
        assert!(viewer.take().is_none());
        assert!(paints.try_recv().is_err());
    }
}
