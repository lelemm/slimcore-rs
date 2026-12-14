//! Offline only. Run cargo test --locked -p slimcore-core --features srtp --test interop.
//! Only the pre-hello Pong is a native response vector (Windows avd_smoke,
//! plugin 2026.42.01.9). Startup, identity, framing and stream parameters
//! below are test choices. Media travels separately from the control channel.
#![cfg(feature = "srtp")]

use slimcore_core::{
    endpoint::Endpoint,
    machine::{Machine, ResultKind, Work},
    media::{AudioFormat, MediaResult, Microphone, Speaker},
    pie::CallKey,
    protocol::State,
    signaling::Record,
    transport::ChannelEndpoint,
    voice::{
        FRAME, MONO,
        network::{RtpConfig, RtpTransport, SrtpKey, SrtpProtection},
        session::VoiceSession,
    },
};
use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

const CHANNEL: u32 = 1;

#[path = "support/local_engine.rs"]
mod local_engine;
use local_engine::LocalEngine;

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
        Box::new(Machine::new(LocalEngine {
            control: control.take().unwrap(),
        }))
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
    let query = br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"message":null}"#;
    endpoint.receive(CHANNEL, query)?;
    let hello: serde_json::Value = serde_json::from_slice(&outbound(&mut endpoint))?;
    assert_eq!(hello["messageName"], "ClientHello");
    assert_eq!(hello["requestId"], 7);
    assert_eq!(hello["version"], "local");
    assert!(endpoint.poll_outbound()?.is_none());

    endpoint.receive(CHANNEL, query)?;
    let reply = outbound(&mut endpoint);
    assert_eq!(
        reply.as_slice(),
        br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"wasSuccessful":true,"message":"offline"}"#,
    );

    let acquire = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerAcquire","isEvent":true,"message":{"args_":{"instanceId":2,"accountObjectId":9}}}"#;
    let begin = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"message":{"args_":{"instanceId":2,"callGuid":"","participantList":["fixture"]}}}"#;
    let ack = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"wasSuccessful":true,"message":{"value":22}}"#;
    // Test the direct record and batch paths traced in docs/DVC-FRAMING.md.
    let batch = [
        br#"{"contentType":"app/piebatch","messages":["#.as_slice(),
        acquire,
        b",",
        begin,
        b"]}",
    ]
    .concat();
    endpoint.receive(CHANNEL, &batch)?;
    assert!(matches!(
        worker.try_recv()?,
        Work::Lifecycle {
            record: Record::Acquire { instance_id: 2, .. },
            completion: None,
            ..
        }
    ));
    let Work::Lifecycle {
        completion: Some(started),
        ..
    } = worker.try_recv()?
    else {
        panic!("expected start")
    };
    // A peer reply cannot complete a locally assigned request.
    endpoint.receive(CHANNEL, ack)?;
    assert!(endpoint.poll_outbound()?.is_none());
    assert!(started.finish(ResultKind::Session(22)));
    assert_eq!(outbound(&mut endpoint), ack);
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
    let start = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":32,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#;
    endpoint.receive(CHANNEL, start)?;
    let Work::Audio(request) = worker.try_recv()? else {
        panic!("expected audio command")
    };
    let command = request.command;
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

    let leave = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerLeaveCall","messageId":33,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#;
    endpoint.receive(CHANNEL, leave)?;
    let Work::Lifecycle {
        event,
        completion: Some(left),
        ..
    } = worker.try_recv()?
    else {
        panic!("expected lifecycle event")
    };
    voice.observe(&event);
    assert!(left.finish(ResultKind::Acknowledged));
    let reply: serde_json::Value = serde_json::from_slice(&outbound(&mut endpoint))?;
    assert_eq!(reply["messageId"], 33);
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
