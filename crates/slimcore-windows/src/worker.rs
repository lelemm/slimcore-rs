//! Thread boundary for a Send DVC processor. No COM pointers cross this boundary.
use crate::AvdEndpoint;
use slimcore_core::transport::{ChannelEndpoint, OutboundMessage};
use std::{
    path::PathBuf,
    sync::mpsc::{SyncSender, sync_channel},
    thread::{Builder, JoinHandle},
};
use windows::Win32::Foundation::E_FAIL;
use windows_core::{Error, Result};

type Task = Box<dyn FnOnce(&mut AvdEndpoint) + Send>;

struct Running {
    tx: SyncSender<Task>,
    thread: JoinHandle<Result<()>>,
}

/// A movable, serial proxy for one native endpoint. Construct one per IronRDP
/// dynamic channel. A rendezvous preserves both operation order and HRESULTs.
pub struct AvdWorker {
    // IronRDP factories cannot return Result. Surface startup failures at open.
    running: Option<Result<Running>>,
}

fn stopped() -> Error {
    Error::new(E_FAIL, "AVD worker stopped unexpectedly")
}

impl AvdWorker {
    /// Start a dedicated MTA thread and wait for the native listener.
    ///
    /// # Safety
    /// Same trust requirements as [AvdEndpoint::load]. Use a trusted absolute
    /// path so concurrent changes to the process working directory are harmless.
    pub unsafe fn new(path: PathBuf) -> Self {
        Self {
            running: Some(unsafe { Self::start(path) }),
        }
    }

    unsafe fn start(path: PathBuf) -> Result<Running> {
        let (tx, rx) = sync_channel::<Task>(0);
        let (ready, init) = sync_channel(0);
        let thread = Builder::new()
            .name("slimcore-avd".into())
            .spawn(move || {
                let mut endpoint = match unsafe { AvdEndpoint::load(path) } {
                    Ok(endpoint) => endpoint,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return Ok(());
                    }
                };
                if ready.send(Ok(())).is_ok() {
                    for task in rx {
                        task(&mut endpoint)
                    }
                }
                endpoint.shutdown()
            })
            .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
        if let Err(error) = init.recv().unwrap_or_else(|_| Err(stopped())) {
            let _ = thread.join();
            return Err(error);
        }
        Ok(Running { tx, thread })
    }

    fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut AvdEndpoint) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let worker = self
            .running
            .as_ref()
            .ok_or_else(stopped)?
            .as_ref()
            .map_err(Clone::clone)?;
        let (tx, rx) = sync_channel(0);
        worker
            .tx
            .send(Box::new(move |endpoint| {
                let _ = tx.send(action(endpoint));
            }))
            .map_err(|_| stopped())?;
        rx.recv().map_err(|_| stopped())?
    }

    /// Retrieve a local close after polling, as for [AvdEndpoint::take_closed].
    pub fn take_closed(&mut self) -> Result<Option<u32>> {
        self.call(|e| Ok(e.take_closed()))
    }

    /// Join the worker and propagate the native shutdown result.
    pub fn shutdown(mut self) -> Result<()> {
        self.finish()
    }
    fn finish(&mut self) -> Result<()> {
        let Some(worker) = self.running.take() else {
            return Ok(());
        };
        let Running { tx, thread } = worker?;
        drop(tx);
        thread.join().map_err(|_| stopped())?
    }
}
impl Drop for AvdWorker {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
impl ChannelEndpoint for AvdWorker {
    type Error = Error;
    fn open(&mut self, id: u32) -> Result<()> {
        self.call(move |e| e.open(id))
    }
    fn receive(&mut self, id: u32, payload: &[u8]) -> Result<()> {
        let owned = payload.to_vec();
        self.call(move |e| e.receive(id, &owned))
    }
    fn poll_outbound(&mut self) -> Result<Option<OutboundMessage>> {
        self.call(|e| e.poll_outbound())
    }
    fn poll_close(&mut self) -> Result<Option<u32>> {
        self.take_closed()
    }

    fn close(&mut self, id: u32) -> Result<()> {
        self.call(move |e| e.close(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ironrdp_bounds_and_init_error() {
        fn processor<E: ChannelEndpoint + Send + 'static>()
        where
            E::Error: Send + Sync + 'static,
        {
        }
        processor::<AvdWorker>();
        // Empty paths fail canonicalization before reaching LoadLibraryExW.
        let mut worker = unsafe { AvdWorker::new(PathBuf::new()) };
        assert!(worker.open(1).is_err());
        assert!(worker.shutdown().is_err());
    }
}
