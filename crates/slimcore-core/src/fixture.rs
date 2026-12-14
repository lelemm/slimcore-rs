//! HIRD CI only. All messages are synthetic complete relay payloads.
//! Supply relay framing externally. Never register this endpoint on a live DVC.
//! Only the fixed test version and opt-in flag can activate the engine.
//! Keys, PCM and SRTP packets stay inside the offline media check.
use crate::{
    dispatch::{Action, Dispatcher},
    endpoint::{Endpoint, Engine},
    identity::Identity,
    media::{AudioFormat, MediaResult, Microphone, Speaker},
    negotiation::{CallAction, Event},
    pie::{AudioCommand, CallKey},
    protocol::{Capabilities, EngineInfo},
    signaling::Signaling,
    voice::{
        FRAME, MONO,
        network::{RtpConfig, RtpTransport, SrtpKey, SrtpProtection},
        session::VoiceSession,
    },
};
use std::{cell::Cell, io, rc::Rc, sync::mpsc, task::Poll, time::Duration};

// Require a synthetic marker so the test cannot imply raw PIE is the DVC format.
const MARKER: &[u8] = b"test-only\0";

fn frame(record: &[u8]) -> Vec<u8> {
    [MARKER, record].concat()
}

pub fn ping() -> Vec<u8> {
    br#"{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42}"#.to_vec()
}

pub fn vm_hello() -> Vec<u8> {
    br#"{"contentType":"scpie","messageName":"VMHello","requestId":7,"version":"hird-ci-only","fixture":true}"#.to_vec()
}

pub fn goodbye() -> Vec<u8> {
    br#"{"contentType":"scpie","messageName":"VMGoodbye"}"#.to_vec()
}

pub fn instance() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"message":null}"#)
}

pub fn acquire() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerAcquire","isEvent":true,"message":{"args_":{"instanceId":2,"accountObjectId":9}}}"#)
}

pub fn begin() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"message":{"args_":{"instanceId":2,"callGuid":"","participantList":["fixture"]}}}"#)
}

pub fn ack() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"wasSuccessful":true,"message":{"value":22}}"#)
}

pub fn start_audio() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":32,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#)
}

pub fn leave() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerLeaveCall","messageId":33,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#)
}

/// Expected synthetic identity response, including the test marker.
pub fn instance_reply() -> Vec<u8> {
    frame(br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"wasSuccessful":true,"message":"offline"}"#)
}

/// Control-only peer. Drain poll_outbound after each received payload.
pub fn endpoint() -> Endpoint {
    make_endpoint(None)
}

/// A single synthetic opening with a bounded recording for offline replay.
/// Create a fresh pair per run so controls cannot span engine replacements.
pub fn controlled_endpoint() -> (Endpoint, Controls) {
    let (tx, rx) = mpsc::sync_channel(2);
    (make_endpoint(Some(tx)), Controls(rx))
}

fn make_endpoint(mut recording: Option<mpsc::SyncSender<Control>>) -> Endpoint {
    let single_use = recording.is_some();
    Endpoint::new(move |_, hello| {
        let allowed = hello.version == "hird-ci-only"
            && hello.request_id == 7
            && hello.options.get("fixture").and_then(|v| v.as_bool()) == Some(true)
            && (!single_use || recording.is_some());
        Box::new(LocalEngine {
            allowed,
            dispatcher: Dispatcher::default(),
            tracker: Signaling::default(),
            control: if allowed { recording.take() } else { None },
            reply: None,
        })
    })
}

pub struct Controls(mpsc::Receiver<Control>);
enum Control {
    Lifecycle(Event),
    Audio(AudioCommand),
}

struct LocalEngine {
    dispatcher: Dispatcher,
    tracker: Signaling,
    allowed: bool,
    control: Option<mpsc::SyncSender<Control>>,
    reply: Option<Vec<u8>>,
}

struct TestIdentity;
impl Identity for TestIdentity {
    fn instance(&self) -> Option<&str> {
        Some("offline")
    }
    fn version(&self, _: &str) -> Option<f64> {
        None
    }
    fn has_method(&self, _: &str) -> Option<bool> {
        None
    }
}

impl Engine for LocalEngine {
    fn poll_start(&mut self) -> Poll<io::Result<EngineInfo>> {
        if !self.allowed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "expected synthetic CI hello",
            )));
        }
        Poll::Ready(Ok(EngineInfo {
            platform: "fixture".into(),
            vdi_vendor: 0,
            rd_client_version: String::new(),
            rd_client_product_name: String::new(),
            rd_client_process_name: String::new(),
            rd_client_sandboxed: false,
            client_os_version: String::new(),
            node_id: None,
            version: "hird-ci-only".into(),
            caps: Capabilities {
                screen_share_fallback: true,
                content_protection: false,
                content_protection_events: false,
            },
            plugin_version: String::new(),
            sc_platform: "fixture".into(),
            is_seamless: false,
        }))
    }

    fn connection_status(&self) -> bool {
        true
    }

    fn receive(&mut self, payload: &[u8]) -> io::Result<()> {
        let record = payload
            .strip_prefix(MARKER)
            .ok_or_else(|| io::Error::other("missing test marker"))?;
        let (actions, _) = self
            .dispatcher
            .dispatch_tracked(record, &TestIdentity, &mut self.tracker)
            .map_err(io::Error::other)?;
        for action in actions {
            let control = match action {
                Action::Reply(reply) => {
                    if self.reply.replace(frame(&reply)).is_some() {
                        return Err(io::Error::other("drain fixture reply first"));
                    }
                    continue;
                }
                Action::Audio(request) => {
                    if self.tracker.session(2).map(|(_, value)| value) != Some(22) {
                        return Err(io::Error::other(
                            "expected synthetic signaling acknowledgment",
                        ));
                    }
                    Control::Audio(request.command)
                }
                Action::Negotiation(
                    event @ Event::Call {
                        action: CallAction::Leave,
                        ..
                    },
                ) => Control::Lifecycle(event),
                _ => continue,
            };
            if let Some(tx) = &self.control {
                tx.try_send(control)
                    .map_err(|_| io::Error::other("fixture recording unavailable"))?;
            }
        }
        Ok(())
    }

    fn poll_outbound(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.reply.take())
    }
}

struct Tone;
impl Microphone for Tone {
    fn format(&self) -> AudioFormat {
        MONO
    }
    fn read(&mut self, _: Duration) -> MediaResult<Option<Vec<i16>>> {
        Ok(Some(
            (0..FRAME)
                .map(|i| if i % 48 < 24 { 5000 } else { -5000 })
                .collect(),
        ))
    }
}

struct Meter(Rc<Cell<bool>>);
impl Speaker for Meter {
    fn format(&self) -> AudioFormat {
        MONO
    }
    fn write(&mut self, pcm: &[i16]) -> MediaResult<()> {
        if pcm.iter().any(|v| v.unsigned_abs() > 100) {
            self.0.set(true);
        }
        Ok(())
    }
}

fn transport(local: u8, remote: u8) -> MediaResult<RtpTransport<SrtpProtection>> {
    RtpTransport::aes128_gcm(
        RtpConfig {
            payload_type: 111,
            local_ssrc: local.into(),
            remote_ssrc: remote.into(),
            sequence: 10,
            timestamp: 0,
        },
        SrtpKey {
            key: &[local; 16],
            salt: &[0; 12],
        },
        SrtpKey {
            key: &[remote; 16],
            salt: &[0; 12],
        },
    )
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct EchoReport {
    pub sent: u64,
    pub received: u64,
    pub heard: bool,
}

impl Controls {
    /// After goodbye or close, replay the recorded start and leave off the
    /// relay thread. Fail on missing controls, silent playback or stale access.
    pub fn verify_echo(self) -> MediaResult<EchoReport> {
        let Control::Audio(command @ AudioCommand::Start(_)) = self.0.try_recv()? else {
            return Err("missing start".into());
        };
        let Control::Lifecycle(event) = self.0.try_recv()? else {
            return Err("missing leave".into());
        };
        if !matches!(self.0.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
            return Err("fixture engine still active".into());
        }
        let heard = Rc::new(Cell::new(false));
        let mut voice = VoiceSession::new(
            CallKey {
                instance_id: 2,
                call_object_id: 5,
            },
            Box::new(Tone),
            Box::new(Meter(heard.clone())),
            transport(1, 2)?,
        );
        let mut echo = transport(2, 1)?;

        if !voice.apply(&command)? {
            return Err("start did not match".into());
        }
        for tick in 0..10 {
            let now = Duration::from_millis(tick * 10);
            let mut response = None;
            voice.capture(Duration::ZERO, |datagram| {
                let packet = echo
                    .receive(&datagram, now)?
                    .ok_or("missing authenticated Opus")?;
                response = Some(echo.send(packet)?);
                Ok(())
            })?;
            voice.receive(&response.ok_or("missing echo")?, now)?;
            voice.play()?;
        }

        let stats = voice.stats().ok_or("inactive fixture")?;
        if !heard.get() || (stats.sent, stats.received) != (10, 10) {
            return Err("incomplete voice echo".into());
        }
        voice.observe(&event);
        if voice.stats().is_some()
            || voice.capture(Duration::ZERO, |_| Err("capture after leave".into()))? != 0
            || voice.apply(&command)?
        {
            return Err("fixture stream survived leave".into());
        }
        Ok(EchoReport {
            sent: stats.sent,
            received: stats.received,
            heard: heard.get(),
        })
    }
}
