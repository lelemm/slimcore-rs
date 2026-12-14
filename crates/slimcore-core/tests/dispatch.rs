use slimcore_core::{
    dispatch::{Action, Dispatcher, Error, MAX_BYTES, MAX_RECORDS, MAX_REPLY_BYTES},
    identity::Identity,
    negotiation::{CallAction, Event, IdRequest},
    pie::{AudioCommand, AudioRequest, CallKey},
};
use std::cell::Cell;

const INSTANCE: &str = r#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":7,"message":null}"#;
const VERSION: &str = r#"{"contentType":"app/pie","messageName":"version","isIdRequest":true,"messageId":8,"message":"example"}"#;
const MUTE: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallMute","messageId":9,"message":{"args_":{"instanceId":2,"callObjectId":4,"mute":true}}}"#;
const LEAVE: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerLeaveCall","messageId":10,"message":{"args_":{"instanceId":2,"callObjectId":4}}}"#;
const UNKNOWN: &str = r#"{"contentType":"app/pie","messageName":"other"}"#;
const CALL: CallKey = CallKey {
    instance_id: 2,
    call_object_id: 4,
};

fn batch(records: &[&str]) -> Vec<u8> {
    format!(
        r#"{{"contentType":"app/piebatch","messages":[{}]}}"#,
        records.join(",")
    )
    .into_bytes()
}

#[derive(Default)]
struct Engine {
    queries: Cell<usize>,
    instance: String,
}

impl Identity for Engine {
    fn instance(&self) -> Option<&str> {
        self.queries.set(self.queries.get() + 1);
        Some(&self.instance)
    }

    fn version(&self, namespace: &str) -> Option<f64> {
        (namespace == "example").then_some(2.0)
    }

    fn has_method(&self, _: &str) -> Option<bool> {
        None
    }
}

#[test]
fn preserve_order_across_methods_and_observe_unanswered_ids() {
    let mut dispatcher = Dispatcher::default();
    let engine = Engine::default();
    let records = batch(&[INSTANCE, MUTE, UNKNOWN, VERSION, LEAVE, MUTE]);
    let actions = dispatcher.dispatch(&records, &engine).unwrap();
    let [
        Action::Negotiation(Event::IdRequest {
            request: IdRequest::Instance,
            message_id: 7,
        }),
        Action::Audio(AudioRequest {
            message_id: Some(9),
            command: AudioCommand::Mute { mute: true, .. },
        }),
        Action::Negotiation(Event::IdRequest {
            request: IdRequest::Version(_),
            message_id: 8,
        }),
        Action::Reply(reply),
        Action::Negotiation(Event::Call {
            action: CallAction::Leave,
            ..
        }),
        Action::Audio(_),
    ] = &actions[..]
    else {
        panic!("unexpected dispatch order")
    };
    let value: serde_json::Value = serde_json::from_slice(reply).unwrap();
    assert_eq!(value["messageId"], 8);
    assert_eq!(value["message"], 2.0);
    assert_eq!(dispatcher.negotiation().instance_request(), Some(7));
    assert_eq!(
        dispatcher.negotiation().last_call_action(CALL),
        Some(CallAction::Leave)
    );
    assert!(dispatcher.dispatch(reply, &engine).unwrap().is_empty());
    assert_eq!(engine.queries.get(), 1);
}

#[test]
fn reject_bad_members_before_querying_or_committing() {
    let mut dispatcher = Dispatcher::default();
    let engine = Engine::default();
    dispatcher.dispatch(VERSION.as_bytes(), &engine).unwrap();
    for bad in [
        MUTE.replace("true", "0"),
        MUTE.replace(r#""message":{"args_":"#, r#""message":["#)
            .replace("}}}", "}]}"),
        MUTE.replace(r#""message":{"#, "").replace("}}}", "}}"),
        LEAVE.replace("callObjectId", "other"),
        UNKNOWN.replace("other", r#"other","messageName":"again"#),
        UNKNOWN.replace(":", ": "),
        String::from_utf8(batch(&[INSTANCE])).unwrap(),
    ] {
        assert!(
            dispatcher
                .dispatch(&batch(&[INSTANCE, LEAVE, &bad]), &engine)
                .is_err()
        );
        assert_eq!(dispatcher.negotiation().instance_request(), None);
        assert_eq!(dispatcher.negotiation().last_call_action(CALL), None);
        assert_eq!(dispatcher.negotiation().version_request(), Some(8));
        assert_eq!(engine.queries.get(), 0);
    }
    for bad in [
        &UNKNOWN[..UNKNOWN.len() - 1],
        &format!("{UNKNOWN}{VERSION}"),
    ] {
        assert!(dispatcher.dispatch(bad.as_bytes(), &engine).is_err());
    }
}

#[test]
fn skip_replies_queries_and_sync_audio() {
    let mut dispatcher = Dispatcher::default();
    for marker in [
        r#""wasSuccessful":null"#,
        r#""wasSuccessful":false"#,
        r#""wasSuccessful":true"#,
        r#""isIdRequest":true"#,
        r#""syncId":1"#,
        r#""other":0,"syncId":1"#,
    ] {
        let input = MUTE.replace(r#""messageId""#, &format!(r#"{marker},"messageId""#));
        assert!(
            dispatcher
                .dispatch(input.as_bytes(), &Engine::default())
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn enforce_input_and_output_budgets_atomically() {
    let mut dispatcher = Dispatcher::default();
    let engine = Engine {
        instance: "x".repeat(MAX_REPLY_BYTES / 2),
        ..Engine::default()
    };
    let mut padded = UNKNOWN.as_bytes().to_vec();
    padded.resize(MAX_BYTES, b' ');
    assert!(dispatcher.dispatch(&padded, &engine).unwrap().is_empty());
    padded.push(b' ');
    assert!(matches!(
        dispatcher.dispatch(&padded, &engine),
        Err(Error::InputLimit)
    ));
    assert!(
        dispatcher
            .dispatch(&batch(&[UNKNOWN; MAX_RECORDS]), &engine)
            .unwrap()
            .is_empty()
    );
    assert!(
        dispatcher
            .dispatch(&batch(&[UNKNOWN; MAX_RECORDS + 1]), &engine)
            .is_err()
    );
    assert!(matches!(
        dispatcher.dispatch(&batch(&[INSTANCE, LEAVE, INSTANCE]), &engine),
        Err(Error::ReplyLimit)
    ));
    assert_eq!(dispatcher.negotiation().instance_request(), None);
    assert_eq!(dispatcher.negotiation().last_call_action(CALL), None);
}

#[test]
fn validate_extension_encoding_and_device_arguments() {
    let mut dispatcher = Dispatcher::default();
    let engine = Engine::default();
    let device = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.EngineSelectAudioDevices","isEvent":true,"message":{"args_":{}}}"#;
    assert!(matches!(
        &dispatcher.dispatch(device.as_bytes(), &engine).unwrap()[..],
        [Action::Audio(AudioRequest {
            message_id: None,
            command: AudioCommand::SelectDevices { .. }
        })]
    ));
    let positional = device.replace("{}", "[null,null]");
    assert!(dispatcher.dispatch(positional.as_bytes(), &engine).is_err());
    let mut invalid = batch(&[INSTANCE, &UNKNOWN.replace('}', r#","unknown":"~"}"#)]);
    let index = invalid.iter().position(|b| *b == b'~').unwrap();
    invalid[index] = 0xff;
    assert!(matches!(
        dispatcher.dispatch(&invalid, &engine),
        Err(Error::Encoding(_))
    ));
    assert_eq!(engine.queries.get(), 0);
}

#[test]
fn tracked_batch_commits_both_histories_or_neither() {
    let mut tracker = slimcore_core::signaling::Signaling::default();
    let mut dispatcher = Dispatcher::default();
    let acquire = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerAcquire","isEvent":true,"message":{"args_":{"instanceId":2,"accountObjectId":9}}}"#;
    let engine = Engine::default();
    assert!(matches!(
        dispatcher.dispatch_tracked(&batch(&[INSTANCE, LEAVE]), &engine, &mut tracker),
        Err(Error::Signaling(_))
    ));
    assert_eq!(engine.queries.get(), 0);
    let input = batch(&[acquire, INSTANCE, LEAVE]);
    let oversized = Engine {
        instance: "x".repeat(MAX_REPLY_BYTES),
        ..Engine::default()
    };
    assert!(matches!(
        dispatcher.dispatch_tracked(&input, &oversized, &mut tracker),
        Err(Error::ReplyLimit)
    ));
    assert_eq!(tracker.account(2), None);
    assert_eq!(dispatcher.negotiation().instance_request(), None);
    let (_, records) = dispatcher
        .dispatch_tracked(&input, &engine, &mut tracker)
        .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(tracker.account(2), Some(9));
    assert_eq!(dispatcher.negotiation().instance_request(), Some(7));
}
