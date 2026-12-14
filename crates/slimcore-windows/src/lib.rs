//! Native Teams AVD DVC host. See the crate README for lifecycle and smoke tests.
#[cfg(windows)]
mod native;
#[cfg(windows)]
pub use native::AvdEndpoint;
