// Synthetic records assembled locally. No connection or captured traffic.
use slimcore_core::pie::CallKey;
use slimcore_core::signaling::{
    Command, Correlation, Error, Method, Outcome, Record, Signaling, parse,
};

fn wire(name: &str, fields: &str) -> String {
    format!(r#"{{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandler{name}",{fields}}}"#)
}

fn request(name: &str, args: &str) -> String {
    wire(
        name,
        &format!(r#""messageId":7,"message":{{"args_":{{"instanceId":1,{args}}}}}"#),
    )
}

fn reply(name: &str, body: &str) -> String {
    wire(
        name,
        &format!(r#""messageId":7,"wasSuccessful":true,"message":{body}"#),
    )
}

fn event(name: &str, args: &str) -> String {
    wire(
        name,
        &format!(r#""isEvent":true,"message":{{"args_":{args}}}"#),
    )
}

fn acquire() -> String {
    event("Acquire", r#"{"instanceId":1,"accountObjectId":9}"#)
}

fn batch(items: &[String]) -> String {
    format!(
        r#"{{"contentType":"app/piebatch","messages":[{}]}}"#,
        items.join(",")
    )
}

const START: &str = "StartSignalingSession";
const JOIN: &str = "JoinSignalingSession";
const START_ARGS: &str = r#""callGuid":"","participantList":["one","two"]"#;
const JOIN_ARGS: &str = r#""joinContext":"sample","callProperties":{"audioDirection":4,"isVideoEnabled":false,"maxVbssChannels":2,"routingFlags":["test"],"extra":0}"#;

fn id(method: Method) -> Correlation {
    Correlation {
        method,
        message_id: 7,
        sync_id: None,
    }
}

#[test]
fn session_readers_have_different_required_fields() {
    let Some(Record::Request {
        command: Command::Start(start),
        ..
    }) = parse(request(START, START_ARGS).as_bytes()).unwrap()
    else {
        panic!()
    };
    assert!(start.call_guid.is_empty());
    assert_eq!(start.participant_list, ["one", "two"]);
    assert!(start.call_properties.is_none());

    let Some(Record::Request {
        command: Command::Join(join),
        ..
    }) = parse(request(JOIN, JOIN_ARGS).as_bytes()).unwrap()
    else {
        panic!()
    };
    assert_eq!(join.join_context, "sample");
    let p = join.call_properties;
    assert_eq!(p.audio_direction, Some(4));
    assert_eq!(p.is_video_enabled, Some(false));
    assert_eq!(p.max_vbss_channels, Some(2));
    assert_eq!(p.routing_flags.unwrap(), ["test"]);

    for item in [
        event("Acquire", r#"{"instanceId":1}"#),
        request(START, r#""callGuid":"x""#),
        request(START, r#""participantList":[]"#),
        request(START, r#""participantList":[{}],"callGuid":"x""#),
        request(JOIN, r#""joinContext":"x""#),
        request(JOIN, r#""joinContext":"x","callProperties":[]"#),
        request(JOIN, r#""joinContext":{},"callProperties":{}"#),
        request("AcceptCall", r#""callObjectId":2"#),
        request(
            "UpdateCallState",
            r#""callObjectId":2,"updateCallStateOptionsJson":{}"#,
        ),
        request("LeaveCall", r#""callObjectId":2,"callObjectId":3"#),
        request("AnswerCall", r#""callObjectId":2,"instanceId":2"#),
        request("AnswerCall", r#""callObjectId":2,"isVideoEnabled":1"#),
        request(START, START_ARGS).replace(r#""messageId""#, r#""wasSuccessful":null,"messageId""#),
        request(START, START_ARGS).replace(r#""messageId""#, r#""isEvent":true,"messageId""#),
        reply(START, "{}"),
        reply("LeaveCall", r#"{"args_":{}}"#),
    ] {
        assert!(matches!(parse(item.as_bytes()), Err(Error::Invalid)));
    }
    let query =
        request(START, START_ARGS).replace(r#""messageId""#, r#""isIdRequest":true,"messageId""#);
    assert!(parse(query.as_bytes()).unwrap().is_none());
}

#[test]
fn correlate_pending_invocations_and_distinguish_failure_layers() {
    let mut state = Signaling::default();
    let start = request(START, START_ARGS);
    let join = request(JOIN, JOIN_ARGS);
    assert!(matches!(
        state.ingest(start.as_bytes()),
        Err(Error::NoHandler)
    ));
    state
        .ingest(batch(&[acquire(), start.clone(), join.clone()]).as_bytes())
        .unwrap();
    assert_eq!(state.account(1), Some(9));
    assert!(state.is_pending(id(Method::Start)));
    assert_eq!(state.session(1), None);
    assert!(matches!(
        state.ingest(start.as_bytes()),
        Err(Error::Duplicate)
    ));
    let ok = reply(START, r#"{"value":22}"#);
    state.ingest(ok.as_bytes()).unwrap();
    assert!(matches!(state.ingest(ok.as_bytes()), Err(Error::Unmatched)));
    let err = reply(
        JOIN,
        r#"{"value":0,"error":"test","errorCause":{"code":-2,"subCode":4}}"#,
    );
    let records = state.ingest(err.as_bytes()).unwrap();
    assert!(
        matches!(&records[0], Record::Reply {outcome: Outcome::HandlerError {cause:Some(c),..},..} if c.code == -2 && c.sub_code == 4)
    );
    assert!(!state.is_pending(id(Method::Join)));
    assert_eq!(state.session(1), Some((id(Method::Start), 22)));
    let failed = wire(
        JOIN,
        r#""messageId":7,"wasSuccessful":false,"errorMessage":"failed""#,
    );
    let records = state
        .ingest(batch(&[join.clone(), failed]).as_bytes())
        .unwrap();
    assert!(matches!(
        &records[1],
        Record::Reply {
            outcome: Outcome::EnvelopeError(_),
            ..
        }
    ));
    assert_eq!(state.session(1), Some((id(Method::Start), 22)));
    state
        .ingest(batch(&[join, reply(JOIN, r#"{"value":12}"#)]).as_bytes())
        .unwrap();
    assert_eq!(state.session(1), Some((id(Method::Join), 12)));
}

#[test]
fn all_controls_complete_only_on_a_matching_acknowledgment() {
    let mut state = Signaling::default();
    state.ingest(acquire().as_bytes()).unwrap();
    let key = CallKey {
        instance_id: 1,
        call_object_id: 3,
    };
    for (method, name, args) in [
        (
            Method::Answer,
            "AnswerCall",
            r#""isVideoEnabled":true,"endpointBehaviors":"x""#,
        ),
        (
            Method::Accept,
            "AcceptCall",
            r#""answerMediaType":0,"clientEndpointCapabilities":4,"muteFlags":1"#,
        ),
        (
            Method::UpdateState,
            "UpdateCallState",
            r#""updateCallStateOptionsJson":"{}","causeId":"x""#,
        ),
        (
            Method::Leave,
            "LeaveCall",
            r#""endpointScope":1,"clientSubCode":2,"clientPhrase":"test""#,
        ),
        (Method::EndForAll, "EndCallForAll", r#""causeId":"x""#),
    ] {
        let req = request(name, &format!(r#""callObjectId":3,{args}"#));
        let sync = |s: String| s.replace(r#""messageId""#, r#""syncId":4,"messageId""#);
        let records = state.ingest(sync(req).as_bytes()).unwrap();
        let Record::Request { command, .. } = &records[0] else {
            panic!()
        };
        match command {
            Command::Answer(a) => assert_eq!(a.is_video_enabled, Some(true)),
            Command::Accept(a) => assert_eq!(a.mute_flags, Some(1)),
            Command::UpdateState(a) => assert_eq!(a.update_call_state_options_json, "{}"),
            Command::Leave(a) => assert_eq!(a.client_sub_code, Some(2)),
            Command::EndForAll(a) => assert_eq!(a.cause_id.as_deref(), Some("x")),
            _ => panic!(),
        }
        let ack = reply(name, "{}");
        assert!(matches!(
            state.ingest(ack.as_bytes()),
            Err(Error::Unmatched)
        ));
        let expected = Correlation {
            sync_id: Some(4),
            ..id(method)
        };
        assert!(state.is_pending(expected));
        state.ingest(sync(ack).as_bytes()).unwrap();
        assert_eq!(state.last_acknowledged(key), Some(expected));
    }
    state.ingest(acquire().as_bytes()).unwrap();
    assert_eq!(state.last_acknowledged(key), None);
}

#[test]
fn failed_batch_is_atomic_and_release_drops_only_its_own_pending_requests() {
    let mut state = Signaling::default();
    let start = request(START, START_ARGS);
    let release = event("Release", r#"{"instanceId":1}"#);
    state
        .ingest(
            batch(&[
                acquire(),
                start,
                event("Acquire", r#"{"instanceId":2,"accountObjectId":8}"#),
            ])
            .as_bytes(),
        )
        .unwrap();
    let ack = reply(START, r#"{"value":4}"#);
    assert!(matches!(
        state.ingest(batch(&[release.clone(), ack.clone()]).as_bytes()),
        Err(Error::Unmatched)
    ));
    assert!(state.is_pending(id(Method::Start)));
    state.ingest(release.as_bytes()).unwrap();
    assert_eq!(state.account(1), None);
    assert_eq!(state.account(2), Some(8));
    assert!(matches!(
        state.ingest(ack.as_bytes()),
        Err(Error::Unmatched)
    ));
}

#[test]
fn reject_unknown_enum_codes_before_dispatch() {
    for (field, maximum) in [
        ("audioDirection", 4),
        ("videoDirection", 4),
        ("screenshareDirection", 4),
        ("datachannelDirection", 4),
        ("mediaPeerType", 12),
        ("connectionType", 1),
        ("invitationType", 2),
        ("targetApplicationType", 2),
    ] {
        for value in [-1, 0, maximum, maximum + 1] {
            let args = format!(r#""joinContext":"x","callProperties":{{"{field}":{value}}}"#);
            assert_eq!(
                parse(request(JOIN, &args).as_bytes()).is_ok(),
                (0..=maximum).contains(&value)
            );
        }
    }
    for (name, field, maximum) in [
        ("AcceptCall", "answerMediaType", 2),
        ("LeaveCall", "endpointScope", 1),
        ("EndCallForAll", "endpointScope", 1),
    ] {
        for value in [-1, 0, maximum, maximum + 1] {
            let args = format!(r#""callObjectId":3,"{field}":{value}"#);
            assert_eq!(
                parse(request(name, &args).as_bytes()).is_ok(),
                (0..=maximum).contains(&value)
            );
        }
    }
}

#[test]
fn optional_cache_generation_keeps_64_bits_and_never_overrides_routing() {
    let item = request(
        "AnswerCall",
        r#""callObjectId":2,"cache":{"generation":4294967296,"instanceId":5}"#,
    );
    assert!(matches!(
        parse(item.as_bytes()),
        Ok(Some(Record::Request {
            instance_id: 1,
            cache_generation: Some(4294967296),
            ..
        }))
    ));
}

#[test]
fn capacity_errors_do_not_evict_live_requests() {
    let mut state = Signaling::default();
    state.ingest(acquire().as_bytes()).unwrap();
    let req = request(START, START_ARGS);
    let items = (0..256)
        .map(|n| req.replace(r#""messageId":7"#, &format!(r#""messageId":{n}"#)))
        .collect::<Vec<_>>();
    state.ingest(batch(&items).as_bytes()).unwrap();
    let extra = req.replace(r#""messageId":7"#, r#""messageId":256"#);
    assert!(matches!(
        state.ingest(extra.as_bytes()),
        Err(Error::Capacity)
    ));
    assert!(state.is_pending(id(Method::Start)));
    state
        .ingest(reply(START, r#"{"value":3}"#).as_bytes())
        .unwrap();
    state.ingest(extra.as_bytes()).unwrap();
}
