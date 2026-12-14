#[path = "support/local_engine.rs"]
mod local_engine;
use local_engine::LocalEngine;
use slimcore_core::{
    endpoint::Engine,
    machine::{Completion, Machine, Phase, ResultKind, Work},
    signaling::{Outcome, Record, parse},
};
use std::sync::mpsc::{self, Receiver};

const ACQUIRE: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerAcquire","isEvent":true,"message":{"args_":{"instanceId":2,"accountObjectId":9}}}"#;
const RELEASE: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerRelease","isEvent":true,"message":{"args_":{"instanceId":2}}}"#;
const START: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerStartSignalingSession","messageId":40,"message":{"args_":{"instanceId":2,"callGuid":"","participantList":["fixture"]}}}"#;
const INSTANCE: &str = r#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":1,"message":null}"#;
const VERSION: &str = r#"{"contentType":"app/pie","messageName":"version","isIdRequest":true,"messageId":2,"message":"fixture"}"#;
const AUDIO: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":32,"message":{"args_":{"instanceId":2,"callObjectId":5}}}"#;

fn batch(items: &[&str]) -> Vec<u8> {
    format!(
        r#"{{"contentType":"app/piebatch","messages":[{}]}}"#,
        items.join(",")
    )
    .into_bytes()
}
fn running() -> (Machine<LocalEngine>, Receiver<Work>) {
    let (control, rx) = mpsc::channel();
    let mut m = Machine::new(LocalEngine { control });
    assert_eq!(m.phase(), Phase::Starting);
    assert!(!m.connection_status());
    assert!(m.poll_start().is_ready());
    assert_eq!(m.phase(), Phase::Running);
    (m, rx)
}
fn pending(m: &mut Machine<LocalEngine>, rx: &Receiver<Work>) -> Completion {
    m.receive(START.as_bytes()).unwrap();
    let Work::Lifecycle {
        completion: Some(token),
        ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    token
}
#[test]
fn either_id_order_and_no_inferred_call() {
    for (records, ids) in [([INSTANCE, VERSION], [1, 2]), ([VERSION, INSTANCE], [2, 1])] {
        let (mut m, rx) = running();
        m.receive(&batch(&records)).unwrap();
        for id in ids {
            let data = m.poll_outbound().unwrap().unwrap();
            let reply: serde_json::Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(reply["messageId"], id);
        }
        assert!(rx.try_recv().is_err());
        assert!(m.signaling().account(2).is_none());
    }
}
#[test]
fn stale_completion_cannot_cross_release_or_reacquisition() {
    for reset in [vec![RELEASE, ACQUIRE], vec![ACQUIRE]] {
        let (mut m, rx) = running();
        m.receive(ACQUIRE.as_bytes()).unwrap();
        rx.try_recv().unwrap();
        let old = pending(&mut m, &rx);
        m.receive(&batch(&reset)).unwrap();
        for _ in reset {
            rx.try_recv().unwrap();
        }
        let new = pending(&mut m, &rx);
        assert!(!old.finish(ResultKind::Session(7)));
        assert!(m.poll_outbound().unwrap().is_none());
        assert!(new.finish(ResultKind::Session(8)));
        assert!(m.poll_outbound().unwrap().is_some());
        assert_eq!(m.signaling().session(2).unwrap().1, 8);
    }
}
#[test]
fn failed_restart_preserves_prior_value() {
    let (mut m, rx) = running();
    m.receive(ACQUIRE.as_bytes()).unwrap();
    rx.try_recv().unwrap();
    assert!(pending(&mut m, &rx).finish(ResultKind::Session(8)));
    m.poll_outbound().unwrap().unwrap();
    assert!(pending(&mut m, &rx).finish(ResultKind::Failed {
        code: 4,
        sub_code: 5
    }));
    let reply = m.poll_outbound().unwrap().unwrap();
    assert!(
        matches!(parse(&reply).unwrap(),Some(Record::Reply{outcome:Outcome::HandlerError{cause:Some(c),..},..}) if c.code==4 && c.sub_code==5)
    );
    assert_eq!(m.signaling().session(2).unwrap().1, 8);
}
#[test]
fn invalid_batch_exposes_neither_work_nor_partial_replies() {
    for records in [
        vec![INSTANCE, START],
        vec![ACQUIRE, START, START],
        vec![ACQUIRE, RELEASE, AUDIO],
    ] {
        let (mut m, rx) = running();
        assert!(m.receive(&batch(&records)).is_err());
        assert_eq!(m.phase(), Phase::Failed);
        assert!(m.poll_outbound().is_err());
        assert!(rx.try_recv().is_err());
        assert!(m.signaling().account(2).is_none());
    }
}
#[test]
fn missing_or_mistyped_completion_is_fatal() {
    for wrong in [true, false] {
        let (mut m, rx) = running();
        m.receive(ACQUIRE.as_bytes()).unwrap();
        rx.try_recv().unwrap();
        let token = pending(&mut m, &rx);
        if wrong {
            assert!(token.finish(ResultKind::Acknowledged));
        } else {
            drop(token);
        }
        assert!(m.poll_outbound().is_err());
        assert_eq!(m.phase(), Phase::Failed);
    }
}
