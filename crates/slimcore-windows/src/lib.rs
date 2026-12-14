//! Native Teams AVD DVC host. See the crate README for lifecycle and smoke tests.
#[cfg(windows)]
mod native;
#[cfg(windows)]
pub use native::AvdEndpoint;
#[cfg(windows)]
mod worker;
#[cfg(windows)]
pub use worker::AvdWorker;
