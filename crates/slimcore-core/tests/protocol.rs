//! Synthetic values exercising recovered wire fields. No production engine or
//! media call is involved. The version and ID come from the DVC probe.
use slimcore_core::{
    endpoint::{Endpoint, Engine, Error},
    protocol::{Capabilities, EngineInfo, Incoming, State, VmHello, decode},
    transport::ChannelEndpoint,
};
use std::{
    io,
    num::NonZeroU64,
    sync::mpsc::{self, Receiver, Sender},
    task::Poll,
};

const HELLO: &[u8] = include_bytes!("fixtures/vmhello.json");
const REPLY: &str = include_str!("fixtures/clienthello.json");
const PING: &[u8] =
    br#"{"contentType":"scpie","messageName":"Ping","timestamp":-9223372036854775808}"#;
const BYE: &[u8] = br#"{"contentType":"scpie","messageName":"VMGoodbye"}"#;

fn info() -> EngineInfo {
    EngineInfo {
        platform: "fixture".into(),
        vdi_vendor: 8,
        rd_client_version: String::new(),
        rd_client_product_name: "Rust \"test\"".into(),
        rd_client_process_name: String::new(),
        rd_client_sandboxed: false,
        client_os_version: String::new(),
        node_id: NonZeroU64::new(u64::MAX),
        version: "test-engine".into(),
        caps: Capabilities {
            screen_share_fallback: false,
            content_protection: true,
            content_protection_events: false,
        },
        plugin_version: String::new(),
        sc_platform: "test-platform".into(),
        is_seamless: false,
    }
}

struct TestEngine {
    ready: Receiver<io::Result<EngineInfo>>,
    next: Option<Vec<u8>>,
    connected: bool,
}

impl Engine for TestEngine {
    fn poll_start(&mut self) -> Poll<io::Result<EngineInfo>> {
        match self.ready.try_recv() {
            Ok(info) => Poll::Ready(info),
            Err(mpsc::TryRecvError::Empty) => Poll::Pending,
            Err(_) => Poll::Ready(Err(io::Error::other("cancelled"))),
        }
    }
    fn connection_status(&self) -> bool {
        self.connected
    }
    fn receive(&mut self, payload: &[u8]) -> io::Result<()> {
        self.connected = false;
        self.next = Some(payload.to_owned());
        Ok(())
    }
    fn poll_outbound(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.next.take())
    }
}

type Started = (u32, VmHello, Sender<io::Result<EngineInfo>>);
fn endpoint(started: Sender<Started>) -> Endpoint {
    Endpoint::new(move |id, hello| {
        let (tx, ready) = mpsc::channel();
        started.send((id, hello, tx)).unwrap();
        Box::new(TestEngine {
            ready,
            next: None,
            connected: true,
        })
    })
}

#[test]
fn exact_prefix_and_typed_hello() {
    let Incoming::Hello(h) = decode(HELLO).unwrap() else {
        panic!()
    };
    assert_eq!(h.request_id, 7);
    assert_eq!(h.version, "2026.47.1.10");
    assert_eq!(h.load_timeout_ms, Some(5000));
    assert_eq!(h.supports_client_queue_overflow, Some(true));
    assert_eq!(h.optimized_screen_share, Some(false));
    assert_eq!(h.options["futureField"]["enabled"], true);
    assert!(matches!(
        decode(&[b" ".as_slice(), HELLO].concat()),
        Ok(Incoming::Engine(_))
    ));
    for tail in [
        r#""requestId":1"#,
        r#""version":"v""#,
        r#""requestId":-1,"version":"v""#,
        r#""requestId":4294967296,"version":"v""#,
        r#""requestId":"1","version":"v""#,
        r#""requestId":7,"version":5"#,
        r#""requestId":7,"version":"v","requestId":8"#,
        r#""requestId":7,"version":"v","messageName":"Ping""#,
        r#""requestId":7,"version":"v","loadTimeoutMs":-1"#,
    ] {
        let invalid = format!(r#"{{"contentType":"scpie","messageName":"VMHello",{tail}}}"#);
        assert!(decode(invalid.as_bytes()).is_err(), "{tail}");
    }
    assert!(
        decode(br#"{"contentType":"scpie","messageName":"Ping","timestamp":9223372036854775808}"#)
            .is_err()
    );
}

fn ping(e: &mut Endpoint, state: u8) {
    e.receive(11, PING).unwrap();
    let msg = e.poll_outbound().unwrap().unwrap();
    assert_eq!(msg.channel_id, 11);
    let expected = format!(
        r#"{{"contentType":"scpie","messageName":"Pong","timestamp":-9223372036854775808,"state":{state}}}"#
    );
    assert_eq!(msg.payload, expected.as_bytes());
}

#[test]
fn handshake_gates_engine_traffic_and_correlates_control() {
    let (tx, rx) = mpsc::channel();
    let mut e = endpoint(tx);
    e.open(11).unwrap();
    ping(&mut e, 0);
    e.receive(11, HELLO).unwrap();
    let (_, _, ready) = rx.try_recv().unwrap();
    e.receive(11, &[255, 0]).unwrap();
    assert!(e.poll_outbound().unwrap().is_none());
    ping(&mut e, 1);
    assert!(e.receive(11, &HELLO[..50]).is_err());
    ready.send(Ok(info())).unwrap();
    assert_eq!(
        e.poll_outbound().unwrap().unwrap().payload,
        REPLY.trim().as_bytes()
    );
    ping(&mut e, 2);
    let data = [0, 255, 0, 17];
    e.receive(11, &data).unwrap();
    assert_eq!(e.poll_outbound().unwrap().unwrap().payload, data);
    ping(&mut e, 3);
    e.receive(11, BYE).unwrap();
    ping(&mut e, 0);
    e.receive(11, &data).unwrap();
    assert!(e.poll_outbound().unwrap().is_none());
}

#[test]
fn reused_ids_cannot_revive_cancelled_operations() {
    let (tx, rx) = mpsc::channel();
    let mut e = endpoint(tx);
    e.open(11).unwrap();
    assert!(e.open(12).is_err());
    assert!(e.receive(12, HELLO).is_err());
    assert!(e.close(12).is_err());
    for action in 0..3 {
        e.receive(11, HELLO).unwrap();
        let (_, _, stale) = rx.try_recv().unwrap();
        match action {
            0 => e.receive(11, BYE).unwrap(),
            1 => {
                e.close(11).unwrap();
                e.open(11).unwrap();
            }
            _ => {}
        }
        e.receive(11, HELLO).unwrap();
        let (_, _, new) = rx.try_recv().unwrap();
        assert!(stale.send(Ok(info())).is_err());
        assert!(e.poll_outbound().unwrap().is_none());
        new.send(Ok(info())).unwrap();
        e.close(11).unwrap();
        e.open(11).unwrap();
        assert!(e.poll_outbound().unwrap().is_none());
    }
}

#[test]
fn no_success_on_failure_or_incomplete_identity() {
    let (tx, rx) = mpsc::channel();
    let mut e = endpoint(tx);
    e.open(11).unwrap();
    let mut invalid = info();
    invalid.version.clear();
    for result in [Err(io::Error::other("failed")), Ok(invalid)] {
        e.receive(11, HELLO).unwrap();
        rx.try_recv().unwrap().2.send(result).unwrap();
        assert!(matches!(
            e.poll_outbound(),
            Err(Error::Engine(_) | Error::MissingIdentity)
        ));
        assert_eq!(e.state(), State::Idle);
        assert!(e.poll_outbound().unwrap().is_none());
    }
}

#[test]
fn omit_default_caps_and_absent_node() {
    let (tx, rx) = mpsc::channel();
    let mut e = endpoint(tx);
    e.open(11).unwrap();
    e.receive(11, HELLO).unwrap();
    let mut i = info();
    i.node_id = None;
    i.caps.screen_share_fallback = true;
    i.caps.content_protection = false;
    rx.try_recv().unwrap().2.send(Ok(i)).unwrap();
    let value: serde_json::Value =
        serde_json::from_slice(&e.poll_outbound().unwrap().unwrap().payload).unwrap();
    assert!(value.get("caps").is_none());
    assert!(value.get("node_id").is_none());
}

#[cfg(feature = "ironrdp")]
mod dvc {
    use super::*;
    use ironrdp_core::{decode as decode_pdu, encode_vec};
    use ironrdp_dvc::{
        DrdynvcClient,
        pdu::{
            ClosePdu, CreateRequestPdu, DataFirstPdu, DataPdu, DrdynvcClientPdu, DrdynvcDataPdu,
            DrdynvcServerPdu,
        },
    };
    use ironrdp_svc::{SvcMessage, SvcProcessor};
    use slimcore_core::{
        ironrdp::{poll, poll_close, register},
        transport::CHANNEL_NAME,
    };

    fn send(c: &mut DrdynvcClient, pdu: DrdynvcServerPdu) -> Vec<SvcMessage> {
        c.process(&encode_vec(&pdu).unwrap()).unwrap()
    }
    fn data(c: &mut DrdynvcClient, id: u32, bytes: &[u8]) -> Vec<SvcMessage> {
        send(
            c,
            DrdynvcServerPdu::Data(DrdynvcDataPdu::Data(DataPdu::new(id, bytes.to_vec()))),
        )
    }
    fn open(c: &mut DrdynvcClient, id: u32) {
        let out = send(
            c,
            DrdynvcServerPdu::Create(CreateRequestPdu::new(id, CHANNEL_NAME.into())),
        );
        assert!(out.iter().any(|m| matches!(
            decode_pdu::<DrdynvcClientPdu>(&m.encode_unframed_pdu().unwrap()).unwrap(),
            DrdynvcClientPdu::Create(_)
        )));
    }
    fn collect(id: u32, messages: &[SvcMessage]) -> Vec<u8> {
        let mut out = Vec::new();
        for m in messages {
            let DrdynvcClientPdu::Data(d) = decode_pdu(&m.encode_unframed_pdu().unwrap()).unwrap()
            else {
                panic!()
            };
            assert_eq!(d.channel_id(), id);
            out.extend_from_slice(match &d {
                DrdynvcDataPdu::Data(d) => d.data(),
                DrdynvcDataPdu::DataFirst(d) => d.data(),
                _ => panic!(),
            });
        }
        out
    }

    #[derive(Default)]
    struct LocalClose(Option<u32>);

    impl ChannelEndpoint for LocalClose {
        type Error = std::convert::Infallible;

        fn open(&mut self, _: u32) -> Result<(), Self::Error> {
            Ok(())
        }
        fn receive(&mut self, id: u32, _: &[u8]) -> Result<(), Self::Error> {
            self.0 = Some(id);
            Ok(())
        }
        fn poll_outbound(
            &mut self,
        ) -> Result<Option<slimcore_core::transport::OutboundMessage>, Self::Error> {
            Ok(None)
        }
        fn poll_close(&mut self) -> Result<Option<u32>, Self::Error> {
            Ok(self.0.take())
        }
        fn close(&mut self, _: u32) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    #[test]
    fn local_close_becomes_a_drdynvc_close_on_its_route() {
        let mut client = register(DrdynvcClient::new(), LocalClose::default);
        open(&mut client, 11);
        assert!(poll_close::<LocalClose>(&mut client, 11).unwrap().is_none());
        assert!(data(&mut client, 11, b"request native close").is_empty());
        let (batch, tunnel) = poll_close::<LocalClose>(&mut client, 11).unwrap().unwrap();
        assert!(tunnel.is_none());
        assert_eq!(batch.channel_id(), 11);
        assert_eq!(batch.messages().len(), 1);
        let encoded = batch.messages()[0].encode_unframed_pdu().unwrap();
        assert_eq!(
            decode_pdu::<DrdynvcClientPdu>(&encoded).unwrap(),
            DrdynvcClientPdu::Close(ClosePdu::new(11))
        );
        assert!(poll_close::<LocalClose>(&mut client, 11).unwrap().is_none());
    }

    #[test]
    fn concurrent_reassembly_async_routing_and_reopen() {
        let (tx, rx) = mpsc::channel();
        let mut c = register(DrdynvcClient::new(), move || endpoint(tx.clone()));
        open(&mut c, 11);
        open(&mut c, 300);
        let body = format!(
            r#"{{"contentType":"scpie","messageName":"VMHello","requestId":42,"version":"test","probe":"{}"}}"#,
            "x".repeat(1700)
        );
        let split = DrdynvcDataPdu::MAX_DATA_SIZE;
        let first = DataFirstPdu::new(300, body.len() as u32, body.as_bytes()[..split].to_vec());
        assert!(
            send(
                &mut c,
                DrdynvcServerPdu::Data(DrdynvcDataPdu::DataFirst(first))
            )
            .is_empty()
        );
        assert!(rx.try_recv().is_err());
        assert!(data(&mut c, 11, HELLO).is_empty());
        let (id, _, ready11) = rx.try_recv().unwrap();
        assert_eq!(id, 11);
        assert!(data(&mut c, 300, &body.as_bytes()[split..]).is_empty());
        let (id, hello, ready300) = rx.try_recv().unwrap();
        assert_eq!(id, 300);
        assert_eq!(hello.options["probe"], "x".repeat(1700));

        let mut large = info();
        large.rd_client_version = "v".repeat(3200);
        ready300.send(Ok(large)).unwrap();
        assert!(poll::<Endpoint>(&mut c, 11).unwrap().is_none());
        let batch = poll::<Endpoint>(&mut c, 300).unwrap().unwrap();
        assert_eq!(batch.channel_id(), 300);
        assert_eq!(batch.messages().len(), 3);
        let reply: serde_json::Value =
            serde_json::from_slice(&collect(300, batch.messages())).unwrap();
        assert_eq!(reply["requestId"], 42);
        assert_eq!(reply["rdClientVersion"], "v".repeat(3200));
        let opaque = [0, 0xff, 0xfb, 1];
        assert_eq!(collect(300, &data(&mut c, 300, &opaque)), opaque);
        let pong = collect(11, &data(&mut c, 11, PING));
        assert!(pong.ends_with(br#""state":1}"#));

        send(&mut c, DrdynvcServerPdu::Close(ClosePdu::new(11)));
        assert!(poll::<Endpoint>(&mut c, 11).unwrap().is_none());
        open(&mut c, 11);
        assert!(data(&mut c, 11, HELLO).is_empty());
        assert!(ready11.send(Ok(info())).is_err());
        assert!(poll::<Endpoint>(&mut c, 11).unwrap().is_none());
        rx.try_recv().unwrap().2.send(Ok(info())).unwrap();
        let batch = poll::<Endpoint>(&mut c, 11).unwrap().unwrap();
        assert_eq!(collect(11, batch.messages()), REPLY.trim().as_bytes());
    }
}

#[test]
fn native_pre_hello_pong() {
    // Windows adapter observation with the real plugin and a synthetic Ping.
    let (tx, _) = mpsc::channel();
    let mut e = endpoint(tx);
    e.open(3).unwrap();
    e.receive(
        3,
        br#"{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42}"#,
    )
    .unwrap();
    assert_eq!(
        e.poll_outbound().unwrap().unwrap().payload,
        br#"{"contentType":"scpie","messageName":"Pong","timestamp":42,"state":0}"#
    );
}

#[test]
fn pie_audio_records_preserve_call_scope_and_device_selection() {
    use slimcore_core::pie::{AudioCommand, CallKey, audio_command};
    let call = CallKey {
        instance_id: 7,
        call_object_id: 42,
    };
    let device = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.EngineSelectAudioDevices","args_":{"speaker":"out","microphone":"in"}}"#;
    assert!(
        matches!(audio_command(device), Ok(Some(AudioCommand::SelectDevices { microphone: Some(m), speaker: Some(s) })) if m == "in" && s == "out")
    );
    for method in ["StartAudio", "StopAudio", "Mute", "MuteSpeaker"] {
        let record = format!(
            r#"{{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCall{method}","args_":{{"instanceId":7,"callObjectId":42,"isLocal":true,"mute":true}}}}"#
        );
        let command = audio_command(record.as_bytes()).unwrap().unwrap();
        match (method, command) {
            ("StartAudio", AudioCommand::Start(t)) | ("StopAudio", AudioCommand::Stop(t)) => {
                assert!(t.call == call && t.is_local == Some(true));
            }
            (
                "Mute",
                AudioCommand::Mute {
                    call: key,
                    mute: true,
                    ..
                },
            )
            | (
                "MuteSpeaker",
                AudioCommand::MuteSpeaker {
                    call: key,
                    mute: true,
                },
            ) => assert!(key == call),
            _ => panic!("unexpected audio command"),
        }
        assert!(audio_command(record.replace("\"instanceId\":7,", "").as_bytes()).is_err());
    }
}

#[test]
fn pie_audio_envelope_distinguishes_events_requests_and_id_queries() {
    use slimcore_core::pie::{AudioCommand, audio_request};
    let start = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":17,"message":{"args_":{"instanceId":1,"callObjectId":2}}}"#;
    let request = audio_request(start.as_bytes()).unwrap().unwrap();
    assert_eq!(request.message_id, Some(17));
    assert!(matches!(request.command, AudioCommand::Start(_)));
    for replacement in [
        "",
        r#""messageId":17,"args_":{},"#,
        r#""messageId":17,"messageId":18,"#,
    ] {
        assert!(
            audio_request(start.replace(r#""messageId":17,"#, replacement).as_bytes()).is_err()
        );
    }
    let lookup = start.replace(r#""messageId":17"#, r#""isIdRequest":true,"messageId":17"#);
    assert!(audio_request(lookup.as_bytes()).unwrap().is_none());
    let event = br#"{"contentType":"app/pie","messageName":"SlimCorePIE.EngineSelectAudioDevices","isEvent":true,"message":{"args_":{"speaker":"out"}}}"#;
    assert!(matches!(
        audio_request(event).unwrap().unwrap().command,
        AudioCommand::SelectDevices {
            speaker: Some(_),
            ..
        }
    ));
}
