//! One endpoint per DVC. Each accepted VMHello owns a fresh engine operation.
//! Dropping the operation discards its private completion queue, including
//! when a peer reuses both channel_id and requestId.

use crate::{
    protocol::{self, EngineInfo, Incoming, State, VmHello},
    transport::{ChannelEndpoint, OutboundMessage},
};
use std::{collections::VecDeque, io, task::Poll};

/// A single engine operation. Implementations must cancel pending work and
/// release the connection on Drop. All methods run on the nonblocking session
/// loop. Never share a result queue between operations.
pub trait Engine: Send {
    /// Return Ready(Ok(...)) only after the negotiated engine is running.
    fn poll_start(&mut self) -> Poll<io::Result<EngineInfo>>;
    /// Connection predicate used to select between Pong states 2 and 3.
    fn connection_status(&self) -> bool;
    fn receive(&mut self, payload: &[u8]) -> io::Result<()>;
    fn poll_outbound(&mut self) -> io::Result<Option<Vec<u8>>>;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("DVC already open")]
    AlreadyOpen,
    #[error("DVC is closed or belongs to a different opening")]
    WrongChannel,
    #[error("invalid SCPie control message")]
    Json(#[from] serde_json::Error),
    #[error("engine startup returned incomplete identity")]
    MissingIdentity,
    #[error("SlimCore engine failed")]
    Engine(#[from] io::Error),
}

enum Session {
    Idle,
    Loading(u32, Box<dyn Engine>),
    Active(Box<dyn Engine>),
}

pub struct Endpoint {
    start: Box<dyn FnMut(u32, VmHello) -> Box<dyn Engine> + Send>,
    channel: Option<u32>,
    session: Session,
    replies: VecDeque<Vec<u8>>,
}

impl Endpoint {
    /// The factory must create a distinct operation for every request, even
    /// when the request ID and version repeat. The engine owns load timeouts.
    pub fn new(start: impl FnMut(u32, VmHello) -> Box<dyn Engine> + Send + 'static) -> Self {
        Self {
            start: Box::new(start),
            channel: None,
            session: Session::Idle,
            replies: VecDeque::new(),
        }
    }

    pub fn state(&self) -> State {
        match &self.session {
            Session::Idle => State::Idle,
            Session::Loading(..) => State::Loading,
            Session::Active(e) if e.connection_status() => State::ConnectedTrue,
            Session::Active(_) => State::ConnectedFalse,
        }
    }

    fn check(&self, id: u32) -> Result<(), Error> {
        (self.channel == Some(id))
            .then_some(())
            .ok_or(Error::WrongChannel)
    }

    fn reset(&mut self) {
        self.session = Session::Idle;
        self.replies.clear();
    }

    fn poll_payload(&mut self) -> Result<Option<Vec<u8>>, Error> {
        if let Some(reply) = self.replies.pop_front() {
            return Ok(Some(reply));
        }
        match &mut self.session {
            Session::Idle => Ok(None),
            Session::Active(engine) => Ok(engine.poll_outbound()?),
            Session::Loading(request, engine) => {
                let Poll::Ready(result) = engine.poll_start() else {
                    return Ok(None);
                };
                let info = result?;
                if [&info.version, &info.platform, &info.sc_platform]
                    .iter()
                    .any(|v| v.trim().is_empty())
                {
                    return Err(Error::MissingIdentity);
                }
                let payload = protocol::client_hello(*request, &info)?;
                if let Session::Loading(_, engine) =
                    std::mem::replace(&mut self.session, Session::Idle)
                {
                    self.session = Session::Active(engine);
                }
                Ok(Some(payload))
            }
        }
    }
}

impl ChannelEndpoint for Endpoint {
    type Error = Error;

    fn open(&mut self, id: u32) -> Result<(), Error> {
        if self.channel.is_some() {
            return Err(Error::AlreadyOpen);
        }
        self.channel = Some(id);
        Ok(())
    }

    fn receive(&mut self, id: u32, payload: &[u8]) -> Result<(), Error> {
        self.check(id)?;
        match protocol::decode(payload)? {
            Incoming::Hello(hello) => {
                // 0x1800168e0 cancels an outstanding load. We replace it immediately.
                self.reset();
                self.session = Session::Loading(hello.request_id, (self.start)(id, hello));
            }
            Incoming::Ping(timestamp) => self
                .replies
                .push_back(protocol::pong(timestamp, self.state())),
            Incoming::Goodbye => self.reset(),
            Incoming::Engine(bytes) => {
                // 0x1800168e0 -> 0x1800155d0 passes the complete opaque block
                // to the connection callback. Early unhandled blocks are ignored.
                if let Session::Active(engine) = &mut self.session {
                    if let Err(e) = engine.receive(bytes) {
                        self.reset();
                        return Err(e.into());
                    }
                }
            }
        }
        Ok(())
    }

    fn poll_outbound(&mut self) -> Result<Option<OutboundMessage>, Error> {
        let Some(channel_id) = self.channel else {
            return Ok(None);
        };
        match self.poll_payload() {
            Ok(payload) => Ok(payload.map(|payload| OutboundMessage {
                channel_id,
                payload,
            })),
            Err(e) => {
                self.reset();
                Err(e)
            }
        }
    }

    fn close(&mut self, id: u32) -> Result<(), Error> {
        self.check(id)?;
        self.reset();
        self.channel = None;
        Ok(())
    }
}
