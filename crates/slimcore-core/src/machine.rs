//! Viewer-side async PIE state machine for one Endpoint startup operation.
//! See docs/DVC-FRAMING.md. Native sync calls have a separate path.
use crate::{
    dispatch::{self, Action},
    endpoint::Engine,
    identity::{self, Identity},
    negotiation::Event,
    pie::{AudioCommand, AudioRequest},
    protocol::EngineInfo,
    signaling::{self, Correlation, Method, Record, Signaling},
};
use std::{
    collections::VecDeque,
    io,
    sync::mpsc::{self, Receiver, TryRecvError},
    task::Poll,
};

/// Implement on the viewer. Methods must never wait for devices or network.
/// Drop must revoke the operation, including work already queued off-thread.
pub trait Runtime: Identity + Send {
    /// Report success only for a running engine with its real identity.
    fn poll_start(&mut self) -> Poll<io::Result<EngineInfo>>;
    fn connection_status(&self) -> bool;
    /// Accept the entire validated batch in order or return an error.
    /// Acquire and Release both invalidate prior work for that instance.
    /// Device commands still require independent local consent.
    fn submit(&mut self, work: Vec<Work>) -> io::Result<()>;
}

pub enum Work {
    Lifecycle {
        event: Event,
        record: Record,
        completion: Option<Completion>,
    },
    Audio(AudioRequest),
}

/// Local results only. Session values are opaque, never call IDs.
#[derive(Clone, Copy)]
pub enum ResultKind {
    Session(u32),
    Acknowledged,
    Failed { code: i32, sub_code: i32 },
}

/// Single-use return path, private to one request even when IDs repeat.
pub struct Completion(mpsc::SyncSender<ResultKind>);
impl Completion {
    /// False if this operation has already been revoked.
    pub fn finish(self, result: ResultKind) -> bool {
        self.0.try_send(result).is_ok()
    }
}

struct Pending {
    instance: u32,
    id: Correlation,
    result: Receiver<ResultKind>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Starting,
    Running,
    Failed,
}

pub struct Machine<R> {
    runtime: R,
    phase: Phase,
    tracker: Signaling,
    pending: Vec<Pending>,
    replies: VecDeque<Vec<u8>>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl<R: Runtime> Machine<R> {
    pub fn new(runtime: R) -> Self {
        Self {
            runtime,
            phase: Phase::Starting,
            tracker: Signaling::default(),
            pending: Vec::new(),
            replies: VecDeque::new(),
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn signaling(&self) -> &Signaling {
        &self.tracker
    }

    fn fail(&mut self) {
        self.phase = Phase::Failed;
        self.pending.clear();
        self.replies.clear();
        self.tracker = Signaling::default();
    }

    fn process(&mut self, payload: &[u8]) -> io::Result<()> {
        let mut next = self.tracker.clone();
        let mut work = Vec::new();
        let mut budget = dispatch::MAX_REPLY_BYTES;
        for msg in &self.replies {
            budget -= msg.len();
        }
        for raw in dispatch::records(payload).map_err(|_| invalid())? {
            let Some(action) = dispatch::parse(raw).map_err(|_| invalid())? else {
                // The VM cannot acknowledge work assigned to the local runtime.
                continue;
            };
            match action {
                Action::Negotiation(event @ Event::IdRequest { .. }) => {
                    if let Some(reply) =
                        identity::reply(&event, &self.runtime).map_err(|_| invalid())?
                    {
                        budget = budget.checked_sub(reply.len()).ok_or_else(invalid)?;
                        if self.replies.len() >= dispatch::MAX_RECORDS {
                            return Err(invalid());
                        }
                        self.replies.push_back(reply);
                    }
                }
                Action::Negotiation(event) => {
                    let record = signaling::parse(raw)
                        .map_err(|_| invalid())?
                        .ok_or_else(invalid)?;
                    next.apply(&record).map_err(|_| invalid())?;
                    let completion = match &record {
                        Record::Acquire { instance_id, .. } | Record::Release { instance_id } => {
                            self.pending.retain(|p| p.instance != *instance_id);
                            None
                        }
                        Record::Request {
                            instance_id, id, ..
                        } => {
                            let (tx, result) = mpsc::sync_channel(1);
                            self.pending.push(Pending {
                                instance: *instance_id,
                                id: *id,
                                result,
                            });
                            Some(Completion(tx))
                        }
                        Record::Reply { .. } => return Err(invalid()),
                    };
                    work.push(Work::Lifecycle {
                        event,
                        record,
                        completion,
                    });
                }
                Action::Audio(request) => {
                    let instance = match &request.command {
                        AudioCommand::SelectDevices { .. } => None,
                        AudioCommand::Start(t) | AudioCommand::Stop(t) => Some(t.call.instance_id),
                        AudioCommand::Mute { call, .. }
                        | AudioCommand::MuteSpeaker { call, .. } => Some(call.instance_id),
                    };
                    if instance.is_some_and(|id| next.account(id).is_none()) {
                        return Err(invalid());
                    }
                    work.push(Work::Audio(request));
                }
                Action::Reply(_) => return Err(invalid()),
            }
        }
        if !work.is_empty() {
            self.runtime.submit(work)?;
        }
        self.tracker = next;
        Ok(())
    }

    fn outbound(&mut self) -> io::Result<Option<Vec<u8>>> {
        if let Some(reply) = self.replies.pop_front() {
            return Ok(Some(reply));
        }
        for (i, p) in self.pending.iter().enumerate() {
            let result = match p.result.try_recv() {
                Ok(value) => value,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            };
            let reply = encode(p.id, result);
            self.tracker.ingest(&reply).map_err(|_| invalid())?;
            self.pending.remove(i);
            return Ok(Some(reply));
        }
        Ok(None)
    }
}

impl<R: Runtime> Engine for Machine<R> {
    fn poll_start(&mut self) -> Poll<io::Result<EngineInfo>> {
        if self.phase != Phase::Starting {
            return Poll::Ready(Err(invalid()));
        }
        let ready = self.runtime.poll_start();
        match &ready {
            Poll::Ready(Ok(_)) => self.phase = Phase::Running,
            Poll::Ready(Err(_)) => self.fail(),
            Poll::Pending => {}
        }
        ready
    }
    fn connection_status(&self) -> bool {
        self.phase == Phase::Running && self.runtime.connection_status()
    }
    fn receive(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.phase != Phase::Running {
            return Err(invalid());
        }
        self.process(bytes).inspect_err(|_| self.fail())
    }
    fn poll_outbound(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.phase != Phase::Running {
            return Err(invalid());
        }
        self.outbound().inspect_err(|_| self.fail())
    }
}

// Preserve the name-first prefix required by the native router. Use the
// existing response parser before committing a local result to the tracker.
fn encode(id: Correlation, result: ResultKind) -> Vec<u8> {
    let name = match id.method {
        Method::Start => "StartSignalingSession",
        Method::Join => "JoinSignalingSession",
        Method::Answer => "AnswerCall",
        Method::Accept => "AcceptCall",
        Method::UpdateState => "UpdateCallState",
        Method::Leave => "LeaveCall",
        Method::EndForAll => "EndCallForAll",
    };
    let message = match result {
        ResultKind::Session(value) => serde_json::json!({"value": value}),
        ResultKind::Acknowledged => serde_json::json!({}),
        ResultKind::Failed { code, sub_code } => {
            serde_json::json!({"errorCause": {"code":code,"subCode":sub_code}})
        }
    };
    format!(r#"{{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandler{name}","messageId":{},"wasSuccessful":true,"message":{message}}}"#,id.message_id).into_bytes()
}
