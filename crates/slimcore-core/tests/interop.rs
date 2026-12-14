//! Offline only. Run cargo test --locked -p slimcore-core --features srtp --test interop.
//! Only the pre-hello Pong is a native response vector (Windows avd_smoke,
//! plugin 2026.42.01.9). Startup, identity, framing and stream parameters
//! below are test choices. Media travels separately from the control channel.
#![cfg(feature = "srtp")]

use slimcore_core::{
    dispatch::{Action, Dispatcher},
    endpoint::{Endpoint, Engine},
    identity::Identity,
    media::{AudioFormat, MediaResult, Microphone, Speaker},
    negotiation::Event,
    pie::{AudioCommand, CallKey},
    protocol::{Capabilities, EngineInfo, State},
    signaling::Signaling,
    transport::ChannelEndpoint,
    voice::{
        FRAME, MONO,
        network::{RtpConfig, RtpTransport, SrtpKey, SrtpProtection},
        session::VoiceSession,
    },
};
use std::{cell::Cell, io, rc::Rc, sync::mpsc, task::Poll, time::Duration};

const CHANNEL: u32 = 1;
// Require a synthetic marker so the test cannot imply raw PIE is the DVC format.
const MARKER: &[u8] = b"test-only\0";

fn frame(record: &[u8]) -> Vec<u8> {
    [MARKER, record].concat()
}

enum Control {
    Lifecycle(Event),
    Audio(AudioCommand),
}

struct LocalEngine {
    dispatcher: Dispatcher,
    tracker: Signaling,
    control: mpsc::Sender<Control>,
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
        Poll::Ready(Ok(EngineInfo {
            platform: "fixture".into(),
            vdi_vendor: 0,
            rd_client_version: String::new(),
            rd_client_product_name: String::new(),
            rd_client_process_name: String::new(),
            rd_client_sandboxed: false,
            client_os_version: String::new(),
            node_id: None,
            version: "local".into(),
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
        let record = payload.strip_prefix(MARKER).expect("test frame");
        let (actions, _) = self
            .dispatcher
            .dispatch_tracked(record, &TestIdentity, &mut self.tracker)
            .map_err(io::Error::other)?;
        for action in actions {
            match action {
                Action::Negotiation(Event::IdRequest { .. }) => (),
                Action::Negotiation(event) => self.control.send(Control::Lifecycle(event)).unwrap(),
                Action::Reply(reply) => assert!(self.reply.replace(frame(&reply)).is_none()),
                Action::Audio(request) => {
                    self.control.send(Control::Audio(request.command)).unwrap()
                }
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

fn outbound(endpoint: &mut Endpoint) -> Vec<u8> {
    let message = endpoint.poll_outbound().unwrap().expect("control reply");
    assert_eq!(message.channel_id, CHANNEL);
    message.payload
}

#[test]
fn scpie_to_internal_pie_and_separate_voice_echo() -> MediaResult<()> {
    let (control, worker) = mpsc::channel();
    let mut control = Some(control);
    let mut endpoint = Endpoint::new(move |id, hello| {
        assert_eq!(id, CHANNEL);
        assert_eq!(hello.version, "2026.47.1.10");
        Box::new(LocalEngine {
            dispatcher: Dispatcher::default(),
            tracker: Signaling::default(),
            control: control.take().unwrap(),
            reply: None,
        })
    });
    endpoint.open(CHANNEL)?;
    endpoint.receive(
        CHANNEL,
        br#"{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42}"#,
    )?;
    assert_eq!(
        outbound(&mut endpoint),
        br#"{"contentType":"scpie","messageName":"Pong","timestamp":42,"state":0}"#
    );

    endpoint.receive(CHANNEL, include_bytes!("fixtures/vmhello.json"))?;
    // While the engine is loading, the same query must produce no reply.
    let query = frame(br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"message":null}"#);
    endpoint.receive(CHANNEL, &query)?;
    let hello: serde_json::Value = serde_json::from_slice(&outbound(&mut endpoint))?;
    assert_eq!(hello["messageName"], "ClientHello");
    assert_eq!(hello["requestId"], 7);
    assert_eq!(hello["version"], "local");
    assert!(endpoint.poll_outbound()?.is_none());

    endpoint.receive(CHANNEL, &query)?;
    let reply = outbound(&mut endpoint);
    assert_eq!(
        reply.strip_prefix(MARKER).unwrap(),
        br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"wasSuccessful":true,"message":"offline"}"#,
    );

    let acquire = frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerAcquire","isEvent":true,"message":{"args_":{"instanceId":2,"accountObjectId":9}}}"#);
    let begin = frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"message":{"args_":{"instanceId":2,"callGuid":"","participantList":["fixture"]}}}"#);
    let ack = frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"wasSuccessful":true,"message":{"value":22}}"#);
    for input in [acquire, begin] {
        endpoint.receive(CHANNEL, &input)?;
        assert!(matches!(
            worker.try_recv()?,
            Control::Lifecycle(Event::Handler { instance_id: 2, .. })
        ));
    }
    // Synthetic acknowledgment. Its opaque value is independent of call ID 5.
    endpoint.receive(CHANNEL, &ack)?;
    assert!(worker.try_recv().is_err());

    // The viewer supplies an approved stream independently of PIE.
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
    assert_eq!(voice.capture(Duration::ZERO, |_| panic!())?, 0);
    let start = frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":32,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#);
    endpoint.receive(CHANNEL, &start)?;
    let Control::Audio(command) = worker.try_recv()? else {
        panic!("expected audio command")
    };
    assert!(voice.apply(&command)?);
    for tick in 0..10 {
        let now = Duration::from_millis(tick * 10);
        let mut response = None;
        voice.capture(Duration::ZERO, |datagram| {
            let packet = echo.receive(&datagram, now)?.expect("authenticated Opus");
            response = Some(echo.send(packet)?);
            Ok(())
        })?;
        voice.receive(&response.expect("echo"), now)?;
        voice.play()?;
    }
    assert!(heard.get());
    let stats = voice.stats().unwrap();
    assert_eq!((stats.sent, stats.received), (10, 10));
    assert!(endpoint.poll_outbound()?.is_none());

    let leave = frame(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerLeaveCall","messageId":33,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#);
    endpoint.receive(CHANNEL, &leave)?;
    let Control::Lifecycle(event) = worker.try_recv()? else {
        panic!("expected lifecycle event")
    };
    voice.observe(&event);
    assert!(voice.stats().is_none());
    assert_eq!(voice.capture(Duration::ZERO, |_| panic!())?, 0);
    assert!(!voice.apply(&command)?);

    endpoint.receive(
        CHANNEL,
        br#"{"contentType":"scpie","messageName":"VMGoodbye"}"#,
    )?;
    assert_eq!(endpoint.state(), State::Idle);
    assert!(matches!(
        worker.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    endpoint.close(CHANNEL)?;
    Ok(())
}
