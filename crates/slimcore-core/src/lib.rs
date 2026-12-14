//! Shared SlimCore endpoint contracts and protocol.
pub mod avsync;
pub mod connectivity;
pub mod endpoint;
pub mod identity;
#[cfg(feature = "ironrdp")]
pub mod ironrdp;
pub mod media;
pub mod negotiation;
pub mod pie;
pub mod protocol;
pub mod transport;
#[cfg(feature = "video")]
pub mod video;
#[cfg(feature = "video")]
pub mod viewer;
#[cfg(feature = "voice")]
pub mod voice;
