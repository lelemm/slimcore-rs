//! Viewer preflight, one opening per relay generation. This cannot start a
//! Teams call. No devices, credentials, addresses or raw inputs are retained.
//! Drain outbound before polling close. The host owns the actual DVC close.
use crate::{
    protocol::{self, Incoming, State},
    transport::{ChannelEndpoint, OutboundMessage},
};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageClass {
    Ping,
    VmHello,
    Goodbye,
    Opaque,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    EngineUnavailable,
    UnsupportedVersion,
    Malformed,
    UnexpectedMessage,
    PeerGoodbye,
    QueueFull,
    TooLarge,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpeningStats {
    pub received: u64,
    pub sent: u64,
    pub received_bytes: u64,
    pub sent_bytes: u64,
    pub last: Option<MessageClass>,
    pub outcome: Option<Outcome>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OpeningError {
    #[error("opening already active")]
    AlreadyOpen,
    #[error("inactive or mismatched channel")]
    WrongChannel,
    #[error("opening has ended")]
    Ended,
}

#[derive(Default)]
pub struct VoiceOpening {
    channel: Option<u32>,
    stats: OpeningStats,
    replies: VecDeque<Vec<u8>>,
    notified: bool,
}

impl VoiceOpening {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn stats(&self) -> OpeningStats {
        self.stats
    }
    fn check(&self, id: u32) -> Result<(), OpeningError> {
        if self.channel == Some(id) {
            Ok(())
        } else {
            Err(OpeningError::WrongChannel)
        }
    }
}

impl ChannelEndpoint for VoiceOpening {
    type Error = OpeningError;
    fn open(&mut self, id: u32) -> Result<(), Self::Error> {
        if self.channel.is_some() {
            return Err(OpeningError::AlreadyOpen);
        }
        *self = Self {
            channel: Some(id),
            ..Self::default()
        };
        Ok(())
    }
    fn receive(&mut self, id: u32, data: &[u8]) -> Result<(), Self::Error> {
        self.check(id)?;
        if self.stats.outcome.is_some() {
            return Err(OpeningError::Ended);
        }
        let stats = &mut self.stats;
        stats.received = stats.received.saturating_add(1);
        stats.received_bytes = stats.received_bytes.saturating_add(data.len() as u64);
        let (class, outcome) = if data.len() > 65536 {
            (MessageClass::Invalid, Some(Outcome::TooLarge))
        } else {
            match protocol::decode(data) {
                Ok(Incoming::Ping(timestamp)) if self.replies.len() < 64 => {
                    self.replies
                        .push_back(protocol::pong(timestamp, State::Idle));
                    (MessageClass::Ping, None)
                }
                Ok(Incoming::Ping(_)) => (MessageClass::Ping, Some(Outcome::QueueFull)),
                Ok(Incoming::Hello(hello)) => (
                    MessageClass::VmHello,
                    Some(if hello.below_minimum() {
                        Outcome::UnsupportedVersion
                    } else {
                        Outcome::EngineUnavailable
                    }),
                ),
                Ok(Incoming::Goodbye) => {
                    self.replies.clear();
                    (MessageClass::Goodbye, Some(Outcome::PeerGoodbye))
                }
                Ok(Incoming::Engine(_)) => (MessageClass::Opaque, Some(Outcome::UnexpectedMessage)),
                Err(_) => (MessageClass::Invalid, Some(Outcome::Malformed)),
            }
        };
        stats.last = Some(class);
        stats.outcome = outcome;
        Ok(())
    }
    fn poll_outbound(&mut self) -> Result<Option<OutboundMessage>, Self::Error> {
        let Some(channel_id) = self.channel else {
            return Ok(None);
        };
        Ok(self.replies.pop_front().map(|payload| {
            self.stats.sent = self.stats.sent.saturating_add(1);
            self.stats.sent_bytes = self.stats.sent_bytes.saturating_add(payload.len() as u64);
            OutboundMessage {
                channel_id,
                payload,
            }
        }))
    }
    fn poll_close(&mut self) -> Result<Option<u32>, Self::Error> {
        if self.notified || self.stats.outcome.is_none() || !self.replies.is_empty() {
            return Ok(None);
        }
        self.notified = true;
        Ok(self.channel)
    }
    fn close(&mut self, id: u32) -> Result<(), Self::Error> {
        self.check(id)?;
        self.channel = None;
        self.replies.clear();
        Ok(())
    }
}
