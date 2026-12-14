//! Synthetic SCPie startup events. No host or engine identity is inferred.
use slimcore_core::{
    endpoint::{Endpoint, Engine, Error},
    protocol::{Capabilities, EngineInfo, FailureIdentity, StartupFailure, State},
    transport::ChannelEndpoint,
};
use std::{
    io,
    sync::mpsc::{self, Receiver, Sender},
    task::Poll,
    time::{Duration, Instant},
};

type Completion = io::Result<EngineInfo>;
struct Pending(Receiver<Completion>);
impl Engine for Pending {
    fn poll_start(&mut self) -> Poll<Completion> {
        self.0.try_recv().map_or(Poll::Pending, Poll::Ready)
    }

    fn connection_status(&self) -> bool {
        true
    }

    fn receive(&mut self, _: &[u8]) -> io::Result<()> {
        panic!("unexpected engine traffic")
    }

    fn poll_outbound(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

fn endpoint() -> (Endpoint, Receiver<Sender<Completion>>) {
    let (tx, operations) = mpsc::channel();
    let mut endpoint = Endpoint::new(move |_, _| {
        let (complete, rx) = mpsc::channel();
        tx.send(complete).unwrap();
        Box::new(Pending(rx))
    });
    endpoint.open(1).unwrap();
    (endpoint, operations)
}

fn identity() -> FailureIdentity {
    FailureIdentity {
        platform: "fixture".into(),
        vdi_vendor: 9,
        rd_client_sandboxed: true,
        plugin_version: "test".into(),
        is_seamless: false,
    }
}

fn hello(e: &mut Endpoint, id: u32, version: &str, options: &str) {
    let msg = format!(
        r#"{{"contentType":"scpie","messageName":"VMHello","requestId":{id},"version":"{version}"{options}}}"#
    );
    e.receive(1, msg.as_bytes()).unwrap();
}

fn failure(e: &mut Endpoint, id: u32, code: i32) {
    let reply = e.poll_outbound().unwrap().unwrap();
    assert_eq!(reply.channel_id, 1);
    let expected = format!(
        r#"{{"contentType":"scpie","messageName":"ClientHello","requestId":{id},"platform":"fixture","vdiVendor":9,"load_errc":{code},"install_errc":{code},"rdClientSandboxed":true,"pluginVersion":"test","scHostDeploy_errc":{code},"isSeamless":false}}"#
    );
    assert_eq!(reply.payload, expected.as_bytes());
}

#[test]
fn version_gate_matches_four_unsigned_components_and_ignores_suffix() {
    let (e, operations) = endpoint();
    let mut e = e.with_failure_identity(identity());
    for version in ["2025.26.65535.65535", "2024.42.0.1-preview"] {
        hello(&mut e, u32::MAX, version, "");
        failure(&mut e, u32::MAX, 24178);
        assert_eq!(e.state(), State::Idle);
        assert!(operations.try_recv().is_err());
    }
    for version in ["2025.027.00.0", "2024.42", "1.2.3.65536", "test"] {
        hello(&mut e, 2, version, "");
        assert!(operations.try_recv().is_ok());
        assert_eq!(e.state(), State::Loading);
        e.close(1).unwrap();
        e.open(1).unwrap();
    }
}

#[test]
fn deadline_defaults_and_local_cap_do_not_overflow() {
    let (mut e, _operations) = endpoint();
    for (options, seconds) in [("", 59), (r#","loadTimeoutMs":18446744073709551615"#, 300)] {
        let before = Instant::now();
        hello(&mut e, 3, "test", options);
        let deadline = e.load_deadline().unwrap();
        let timeout = Duration::from_secs(seconds);
        assert!(deadline >= before + timeout && deadline <= Instant::now() + timeout);
    }
    e.close(1).unwrap();
    assert!(e.load_deadline().is_none());
}

#[test]
fn timeout_drops_operation_before_ping_and_without_host_stays_local() {
    let (mut e, operations) = endpoint();
    let options = r#","loadTimeoutMs":0"#;
    hello(&mut e, 4, "test", options);
    assert!(matches!(
        e.poll_outbound(),
        Err(Error::Startup(StartupFailure::Timeout))
    ));
    let stale = operations.try_recv().unwrap();
    assert!(stale.send(Err(io::Error::other("late"))).is_err());

    let mut e = e.with_failure_identity(identity());
    hello(&mut e, 4, "test", options);
    e.receive(
        1,
        br#"{"contentType":"scpie","messageName":"Ping","timestamp":1}"#,
    )
    .unwrap();
    failure(&mut e, 4, 24058);
    assert_eq!(e.state(), State::Idle);
    assert_eq!(
        e.poll_outbound().unwrap().unwrap().payload,
        br#"{"contentType":"scpie","messageName":"Pong","timestamp":1,"state":0}"#
    );
    assert!(e.poll_outbound().unwrap().is_none());
}

#[test]
fn replacement_cancels_previous_before_reporting_new_failure() {
    let (e, operations) = endpoint();
    let mut e = e.with_failure_identity(identity());
    hello(&mut e, 5, "test", "");
    let stale = operations.try_recv().unwrap();
    hello(&mut e, 5, "test", "");
    assert!(stale.send(Err(io::Error::other("late"))).is_err());
    let new = operations.try_recv().unwrap();
    new.send(Err(io::Error::other(StartupFailure::Timeout)))
        .unwrap();
    failure(&mut e, 5, 840);
    assert_eq!(e.state(), State::Loading);
    failure(&mut e, 5, 24058);
    assert_eq!(e.state(), State::Idle);
    hello(&mut e, 6, "test", "");
    operations
        .try_recv()
        .unwrap()
        .send(Err(io::Error::other("local only")))
        .unwrap();
    assert!(matches!(e.poll_outbound(), Err(Error::Engine(_))));
    assert!(e.poll_outbound().unwrap().is_none());
}

#[test]
fn late_mode_reports_timeout_once_and_still_requires_an_engine() {
    let (e, operations) = endpoint();
    let mut e = e.with_failure_identity(identity());
    hello(
        &mut e,
        7,
        "test",
        r#","loadTimeoutMs":0,"enableLateOptimizationAfterTimeout":true"#,
    );
    let original = e.load_deadline().unwrap();
    failure(&mut e, 7, 24058);
    assert_eq!(e.load_deadline(), Some(original + Duration::from_secs(59)));
    assert_eq!(e.state(), State::Loading);
    e.receive(1, b"ignored").unwrap();
    assert!(e.poll_outbound().unwrap().is_none());
    let host = identity();
    operations
        .try_recv()
        .unwrap()
        .send(Ok(EngineInfo {
            platform: host.platform,
            vdi_vendor: host.vdi_vendor,
            rd_client_version: String::new(),
            rd_client_product_name: String::new(),
            rd_client_process_name: String::new(),
            rd_client_sandboxed: host.rd_client_sandboxed,
            client_os_version: String::new(),
            node_id: None,
            version: "running".into(),
            caps: Capabilities {
                screen_share_fallback: true,
                content_protection: false,
                content_protection_events: false,
            },
            plugin_version: host.plugin_version,
            sc_platform: "fixture".into(),
            is_seamless: host.is_seamless,
        }))
        .unwrap();
    let reply = e.poll_outbound().unwrap().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&reply.payload).unwrap();
    assert_eq!(value["requestId"], 7);
    assert_eq!(value["version"], "running");
    assert!(value.get("load_errc").is_none());
    assert_eq!(e.state(), State::ConnectedTrue);
    assert!(e.load_deadline().is_none());
}

#[test]
#[ignore = "waits for the full late optimization grace interval"]
fn silent_late_operation_expires_without_a_second_reply() {
    let (e, operations) = endpoint();
    let mut e = e.with_failure_identity(identity());
    hello(
        &mut e,
        8,
        "test",
        r#","loadTimeoutMs":0,"enableLateOptimizationAfterTimeout":true"#,
    );
    let sender = operations.try_recv().unwrap();
    failure(&mut e, 8, 24058);
    std::thread::sleep(
        e.load_deadline()
            .unwrap()
            .saturating_duration_since(Instant::now()),
    );
    assert!(e.poll_outbound().unwrap().is_none());
    assert!(sender.send(Err(io::Error::other("late"))).is_err());
    assert_eq!(e.state(), State::Idle);
    assert!(e.load_deadline().is_none());
}

#[test]
fn undrained_replies_are_bounded_and_goodbye_discards_pending_work() {
    let (e, operations) = endpoint();
    let mut e = e.with_failure_identity(identity());
    hello(&mut e, 9, "test", "");
    hello(&mut e, 10, "test", "");
    e.receive(1, br#"{"contentType":"scpie","messageName":"VMGoodbye"}"#)
        .unwrap();
    assert!(e.poll_outbound().unwrap().is_none());
    for _ in 0..2 {
        assert!(
            operations
                .try_recv()
                .unwrap()
                .send(Err(io::Error::other("stale")))
                .is_err()
        );
    }
    hello(&mut e, 11, "test", "");
    let ping = br#"{"contentType":"scpie","messageName":"Ping","timestamp":1}"#;
    for _ in 0..64 {
        e.receive(1, ping).unwrap();
    }
    assert!(matches!(e.receive(1, ping), Err(Error::QueueFull)));
    assert_eq!(e.state(), State::Idle);
    assert!(e.poll_outbound().unwrap().is_none());
}

#[cfg(feature = "ironrdp")]
#[test]
fn timeout_reply_traverses_the_open_ironrdp_channel() {
    use ironrdp_core::{decode, encode_vec};
    use ironrdp_dvc::{
        DrdynvcClient,
        pdu::{CreateRequestPdu, DataPdu, DrdynvcClientPdu, DrdynvcDataPdu, DrdynvcServerPdu},
    };
    use ironrdp_svc::SvcProcessor;
    use slimcore_core::{
        ironrdp::{poll, register},
        transport::CHANNEL_NAME,
    };

    let mut client = register(DrdynvcClient::new(), || {
        Endpoint::new(|_, _| Box::new(Pending(mpsc::channel().1))).with_failure_identity(identity())
    });
    let open = DrdynvcServerPdu::Create(CreateRequestPdu::new(300, CHANNEL_NAME.into()));
    client.process(&encode_vec(&open).unwrap()).unwrap();
    let hello = br#"{"contentType":"scpie","messageName":"VMHello","requestId":42,"version":"test","loadTimeoutMs":0}"#;
    let data = DrdynvcServerPdu::Data(DrdynvcDataPdu::Data(DataPdu::new(300, hello.to_vec())));
    let messages = client.process(&encode_vec(&data).unwrap()).unwrap();
    assert_eq!(messages.len(), 1);
    let bytes = messages[0].encode_unframed_pdu().unwrap();
    let DrdynvcClientPdu::Data(frame) = decode(&bytes).unwrap() else {
        panic!()
    };
    assert_eq!(frame.channel_id(), 300);
    let DrdynvcDataPdu::Data(data) = frame else {
        panic!()
    };
    let reply: serde_json::Value = serde_json::from_slice(data.data()).unwrap();
    assert_eq!(reply["requestId"], 42);
    assert_eq!(reply["load_errc"], 24058);
    assert!(reply.get("version").is_none());
    assert!(poll::<Endpoint>(&mut client, 300).unwrap().is_none());
}
