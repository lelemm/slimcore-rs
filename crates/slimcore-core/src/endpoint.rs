//! One endpoint per DVC. Each accepted VMHello owns a fresh engine operation.
//! Dropping the operation discards its private completion queue, including
//! when a peer reuses both channel_id and requestId.

use crate::{
    protocol::{self, EngineInfo, FailureIdentity, Incoming, StartupFailure, State, VmHello},
    transport::{ChannelEndpoint, OutboundMessage},
};
use std::{
    collections::VecDeque,
    io,
    task::Poll,
    time::{Duration, Instant},
};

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
    #[error(transparent)]
    Startup(#[from] StartupFailure),
    #[error("too many undrained SCPie replies")]
    QueueFull,
    #[error("SlimCore engine failed")]
    Engine(#[from] io::Error),
}

// Native default at 0x18001439c.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(59);
// Local resource limits.
const LATE_GRACE: Duration = Duration::from_secs(59);
const MAX_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_REPLIES: usize = 64;

struct Load {
    request: u32,
    engine: Box<dyn Engine>,
    deadline: Instant,
    late: bool,
    timeout_sent: bool,
}

enum Session {
    Idle,
    Loading(Load),
    Active(Box<dyn Engine>),
}

pub struct Endpoint {
    start: Box<dyn FnMut(u32, VmHello) -> Box<dyn Engine> + Send>,
    channel: Option<u32>,
    session: Session,
    replies: VecDeque<Vec<u8>>,
    host: Option<FailureIdentity>,
}

impl Endpoint {
    /// The factory must create a distinct operation for every request, even
    /// when the request ID and version repeat. The factory and engine Drop must not block.
    pub fn new(start: impl FnMut(u32, VmHello) -> Box<dyn Engine> + Send + 'static) -> Self {
        Self {
            start: Box::new(start),
            channel: None,
            session: Session::Idle,
            replies: VecDeque::new(),
            host: None,
        }
    }

    /// Enable correlated failure replies using this host's pre-start identity.
    /// Without this, failures surface locally and replacement is silent.
    /// The session must drain replies regularly (up to 64 queued).
    pub fn with_failure_identity(mut self, host: FailureIdentity) -> Self {
        self.host = Some(host);
        self
    }

    /// Arrange a session-loop poll at this instant even when the engine is
    /// silent. Recheck after each input or poll, including a late timeout.
    /// Loads default to 59 s and are capped at 300 s. A peer requesting
    /// late optimization gets at most 59 s extra after a timeout reply.
    pub fn load_deadline(&self) -> Option<Instant> {
        match &self.session {
            Session::Loading(load) => Some(load.deadline),
            _ => None,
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

    fn queue(&mut self, reply: Vec<u8>) -> Result<(), Error> {
        if self.replies.len() >= MAX_REPLIES {
            self.reset();
            return Err(Error::QueueFull);
        }
        self.replies.push_back(reply);
        Ok(())
    }

    fn failure(&mut self, request: u32, reason: StartupFailure) -> Result<(), Error> {
        let Some(host) = &self.host else {
            return Err(reason.into());
        };
        if host.platform.trim().is_empty() {
            self.reset();
            return Err(Error::MissingIdentity);
        }
        self.queue(protocol::failed_hello(request, host, reason)?)
    }

    fn expire(&mut self) -> Result<(), Error> {
        let Session::Loading(load) = &mut self.session else {
            return Ok(());
        };
        let now = Instant::now();
        if now < load.deadline {
            return Ok(());
        }
        if load.timeout_sent {
            self.session = Session::Idle;
            return Ok(());
        }
        let request = load.request;
        // 0x180013d94 -> 0x180016288 keeps the operation pending
        // after reporting timeout only with late optimization enabled.
        let hard_deadline = load.deadline + LATE_GRACE;
        if load.late && now < hard_deadline && self.host.is_some() {
            load.timeout_sent = true;
            load.deadline = hard_deadline;
        } else {
            self.session = Session::Idle;
        }
        self.failure(request, StartupFailure::Timeout)
    }

    fn hello(&mut self, id: u32, hello: VmHello) -> Result<(), Error> {
        // 0x1800168e0 queues the replacement until cancellation completes.
        // Here dropping the private operation retires it immediately.
        let cancelled = match std::mem::replace(&mut self.session, Session::Idle) {
            Session::Loading(load) if self.host.is_some() => Some(load.request),
            _ => None,
        };
        if let Some(request) = cancelled {
            self.failure(request, StartupFailure::Cancelled)?;
        }
        if hello.below_minimum() {
            return self.failure(hello.request_id, StartupFailure::VersionTooOld);
        }
        let timeout = hello
            .load_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_TIMEOUT)
            .min(MAX_TIMEOUT);
        self.session = Session::Loading(Load {
            request: hello.request_id,
            deadline: Instant::now() + timeout,
            late: hello
                .enable_late_optimization_after_timeout
                .unwrap_or(false),
            timeout_sent: false,
            engine: (self.start)(id, hello),
        });
        Ok(())
    }

    fn poll_payload(&mut self) -> Result<Option<Vec<u8>>, Error> {
        self.expire()?;
        if let Some(reply) = self.replies.pop_front() {
            return Ok(Some(reply));
        }
        match &mut self.session {
            Session::Idle => Ok(None),
            Session::Active(engine) => Ok(engine.poll_outbound()?),
            Session::Loading(load) => {
                let request = load.request;
                let result = load.engine.poll_start();
                if Instant::now() >= load.deadline {
                    // A completion cannot be polled twice. Terminate an
                    // operation that crossed its deadline during poll_start.
                    if result.is_ready() {
                        load.late = false;
                    }
                    self.expire()?;
                    return Ok(self.replies.pop_front());
                }
                let info = match result {
                    Poll::Pending => return Ok(None),
                    Poll::Ready(Ok(info)) => info,
                    Poll::Ready(Err(e)) => {
                        let Some(&reason) =
                            e.get_ref().and_then(|e| e.downcast_ref::<StartupFailure>())
                        else {
                            return Err(e.into());
                        };
                        self.session = Session::Idle;
                        self.failure(request, reason)?;
                        return Ok(self.replies.pop_front());
                    }
                };
                if [&info.version, &info.platform, &info.sc_platform]
                    .iter()
                    .any(|v| v.trim().is_empty())
                {
                    return Err(Error::MissingIdentity);
                }
                let payload = protocol::client_hello(request, &info)?;
                if let Session::Loading(load) = std::mem::replace(&mut self.session, Session::Idle)
                {
                    self.session = Session::Active(load.engine);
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
            Incoming::Hello(hello) => self.hello(id, hello)?,
            Incoming::Ping(timestamp) => {
                self.expire()?;
                self.queue(protocol::pong(timestamp, self.state()))?;
            }
            Incoming::Goodbye => self.reset(),
            Incoming::Engine(bytes) => {
                // 0x1800168e0 -> 0x1800155d0 passes the complete opaque block
                // to the connection callback. Early unhandled blocks are ignored.
                if let Session::Active(engine) = &mut self.session
                    && let Err(e) = engine.receive(bytes)
                {
                    self.reset();
                    return Err(e.into());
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
