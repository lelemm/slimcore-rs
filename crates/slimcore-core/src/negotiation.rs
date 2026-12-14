//! Passive observation of post-hello PIE requests. Create one observer per
//! engine operation. The plugin (370a59ef, 0x1800168e0) passes non-control
//! input to 0x1800155d0 when a receiver exists. Only feed complete PIE JSON
//! here after transport decoding. No replies or readiness decisions.
//!
//! SlimCoreVdi.dll 2026.42.1.17 (SHA-256
//! 5bfe2087c0dee9d1d88b3443d205dd86f14fda60454d7684608a5002d56d5399):
//! 0x180974f4c uses 0x18097571c (wide string prefixes) to route ID requests
//! to 0x180973bc0. Its two names are at 0x180fbd478 and 0x180fbd488.
//! The version namespace is the message string (0x180971094 -> 0x1809700a0
//! -> 0x18097a85c -> 0x18097a904). The instance path ignores the value.
//! 2026.47.1.11 (ccc26ccc in docs/slimcore-baseline.json) adds check/method
//! at 0x181032d78. Both string paths in 0x1809bd414 use 0x1809ba7a0.

use crate::pie::{self, CallKey, Route};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::VecDeque;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid PIE framing")]
    Pie(#[from] pie::Error),
    #[error("invalid PIE negotiation record")]
    Json(#[from] serde_json::Error),
    #[error("PIE envelope does not match dispatch route")]
    Envelope,
}

#[derive(PartialEq, Eq)]
pub enum IdRequest {
    Instance,
    Version(String),
    /// Only observed in 2026.47.1.11. Recognition does not imply support.
    CheckMethod(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandlerAction {
    Acquire,
    Release,
    StartSignalingSession,
    JoinSignalingSession,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallAction {
    Answer,
    Accept,
    UpdateState,
    Leave,
    EndForAll,
}

/// Only the routing fields of requests are projected. Additional arguments,
/// defaults, signedness and successful execution are outside this observer.
#[derive(PartialEq, Eq)]
pub enum Event {
    IdRequest {
        message_id: u32,
        request: IdRequest,
    },
    Handler {
        instance_id: u32,
        action: HandlerAction,
    },
    Call {
        call: CallKey,
        action: CallAction,
    },
}

/// Local bound on remembered call keys, independent of the protocol.
const HISTORY: usize = 64;

#[derive(Default)]
pub struct Negotiation {
    instance_request: Option<u32>,
    version_request: Option<u32>,
    method_request: Option<u32>,
    calls: VecDeque<(CallKey, CallAction)>,
}

impl Negotiation {
    /// Latest observed message IDs. Neither arrival order nor uniqueness
    /// across requests is assumed.
    pub fn instance_request(&self) -> Option<u32> {
        self.instance_request
    }
    pub fn version_request(&self) -> Option<u32> {
        self.version_request
    }
    pub fn method_request(&self) -> Option<u32> {
        self.method_request
    }

    /// Latest request for one of the 64 most recently seen call keys.
    /// Handler acquire and release clear prior observations for that instance.
    pub fn last_call_action(&self, call: CallKey) -> Option<CallAction> {
        self.calls
            .iter()
            .find(|(key, _)| *key == call)
            .map(|(_, action)| *action)
    }

    /// Ignore unrelated methods. Parse a batch before updating any state.
    pub fn observe(&mut self, payload: &[u8]) -> Result<Vec<Event>, Error> {
        let mut events = Vec::new();
        if payload.starts_with(br#"{"contentType":"app/piebatch""#) {
            for member in pie::batch(payload)? {
                if let Some(event) = parse(member.get().as_bytes())? {
                    events.push(event);
                }
            }
        } else if let Some(event) = parse(payload)? {
            events.push(event);
        }

        for event in &events {
            match event {
                Event::IdRequest {
                    message_id,
                    request,
                } => {
                    let slot = match request {
                        IdRequest::Instance => &mut self.instance_request,
                        IdRequest::Version(_) => &mut self.version_request,
                        IdRequest::CheckMethod(_) => &mut self.method_request,
                    };
                    *slot = Some(*message_id);
                }
                Event::Handler {
                    instance_id,
                    action: HandlerAction::Acquire | HandlerAction::Release,
                } => self
                    .calls
                    .retain(|(key, _)| key.instance_id != *instance_id),
                Event::Handler { .. } => (),
                Event::Call { call, action } => {
                    self.calls.retain(|(key, _)| key != call);
                    if self.calls.len() == HISTORY {
                        self.calls.pop_front();
                    }
                    self.calls.push_back((*call, *action));
                }
            }
        }
        Ok(events)
    }
}

// 0x180972098 reads messageId and messageName, tests isInvokable, then
// selects message. Acquire/Release use 0x180971e24 and require isEvent.
// Consume the prefix fields too so duplicate JSON keys cannot change routes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<'a> {
    #[serde(rename = "contentType")]
    _content: &'a str,
    #[serde(rename = "messageName")]
    _name: &'a str,
    is_id_request: Option<bool>,
    is_event: Option<bool>,
    message_id: Option<u32>,
    #[serde(default, borrow, deserialize_with = "present")]
    message: Option<&'a RawValue>,
    #[serde(default, borrow, deserialize_with = "present")]
    was_successful: Option<&'a RawValue>,
}

// Preserve the distinction between absent and explicitly null. Even an
// unsuccessful or malformed reply must never be reflected as a request.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    args_: &'a RawValue,
}

fn arguments<T: serde::de::DeserializeOwned>(env: Envelope, event: bool) -> Result<T, Error> {
    let message = env.message.ok_or(Error::Envelope)?;
    let valid = if event {
        env.is_event == Some(true)
    } else {
        env.message_id.is_some()
    };
    if !valid || env.is_id_request == Some(true) || !message.get().starts_with('{') {
        return Err(Error::Envelope);
    }
    let body: Message = serde_json::from_str(message.get())?;
    // serde also accepts positional arrays for structs. Only project named fields.
    if !body.args_.get().starts_with('{') {
        return Err(Error::Envelope);
    }
    Ok(serde_json::from_str(body.args_.get())?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Instance {
    instance_id: u32,
}

fn parse(record: &[u8]) -> Result<Option<Event>, Error> {
    let header = pie::header(record)?;
    if header.route == Route::IdRequest {
        if !matches!(header.name, b"instance" | b"version" | b"check/method") {
            return Ok(None);
        }
        let env: Envelope = serde_json::from_slice(record)?;
        if env.was_successful.is_some() {
            return Ok(None);
        }
        let message = env.message.ok_or(Error::Envelope)?;
        let request = match header.name {
            b"instance" => IdRequest::Instance,
            b"version" => IdRequest::Version(serde_json::from_str(message.get())?),
            _ => IdRequest::CheckMethod(serde_json::from_str(message.get())?),
        };
        return Ok(Some(Event::IdRequest {
            message_id: env.message_id.ok_or(Error::Envelope)?,
            request,
        }));
    }

    let Some(method) = header.name.strip_prefix(b"SlimCorePIE.CallHandler") else {
        return Ok(None);
    };
    // 2026.42.1.17: dispatch table entry target -> args_ object reader.
    let handler = match method {
        b"Acquire" => Some(HandlerAction::Acquire), // 0x180139140 -> 0x180180cac
        b"Release" => Some(HandlerAction::Release), // 0x1801396b0 -> 0x1801801c8
        b"StartSignalingSession" => Some(HandlerAction::StartSignalingSession), // 0x180137c80 -> 0x1801841e0
        b"JoinSignalingSession" => Some(HandlerAction::JoinSignalingSession), // 0x1801392d0 -> 0x180182ad8
        _ => None,
    };
    let call_action = match method {
        b"AnswerCall" => Some(CallAction::Answer), // 0x18013e050 -> 0x180181530
        b"AcceptCall" => Some(CallAction::Accept), // 0x18013fb70 -> 0x180180b90
        b"UpdateCallState" => Some(CallAction::UpdateState), // 0x18014cf70 -> 0x180184760
        b"LeaveCall" => Some(CallAction::Leave),   // 0x18014e830 -> 0x1801825a0
        b"EndCallForAll" => Some(CallAction::EndForAll), // 0x1801375d0 -> 0x1801825a0
        _ => None,
    };
    if handler.is_none() && call_action.is_none() {
        return Ok(None);
    }
    let env: Envelope = serde_json::from_slice(record)?;
    if env.was_successful.is_some() {
        return Ok(None);
    }
    if let Some(action) = handler {
        let event = matches!(action, HandlerAction::Acquire | HandlerAction::Release);
        let args: Instance = arguments(env, event)?;
        return Ok(Some(Event::Handler {
            instance_id: args.instance_id,
            action,
        }));
    }
    Ok(Some(Event::Call {
        call: arguments(env, false)?,
        action: call_action.ok_or(Error::Envelope)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic projections of routing fields only, never emitted to a peer.
    const VERSION: &str = r#"{"contentType":"app/pie","messageName":"version","isIdRequest":true,"messageId":7,"message":"SlimCorePIE"}"#;
    const LEAVE: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerLeaveCall","messageId":8,"message":{"args_":{"instanceId":1,"callObjectId":5}}}"#;
    const RELEASE: &str = r#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerRelease","isEvent":true,"message":{"args_":{"instanceId":1}}}"#;

    fn batch(records: &[&str]) -> String {
        format!(
            r#"{{"contentType":"app/piebatch","messages":[{}]}}"#,
            records.join(",")
        )
    }

    #[test]
    fn queries_use_the_id_route_and_a_direct_message_value() {
        let mut n = Negotiation::default();
        let records = batch(&[
            VERSION,
            r#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":8,"message":{}}"#,
            r#"{"contentType":"app/pie","messageName":"check/method","isIdRequest":true,"messageId":9,"message":"SlimCorePIE.CallHandlerLeaveCall"}"#,
        ]);
        assert!(
            n.observe(records.as_bytes()).unwrap()
                == [
                    Event::IdRequest {
                        message_id: 7,
                        request: IdRequest::Version("SlimCorePIE".into())
                    },
                    Event::IdRequest {
                        message_id: 8,
                        request: IdRequest::Instance
                    },
                    Event::IdRequest {
                        message_id: 9,
                        request: IdRequest::CheckMethod("SlimCorePIE.CallHandlerLeaveCall".into())
                    },
                ]
        );
        assert_eq!(
            (
                n.version_request(),
                n.instance_request(),
                n.method_request()
            ),
            (Some(7), Some(8), Some(9))
        );
        assert!(
            n.observe(VERSION.replace("true", "false").as_bytes())
                .unwrap()
                .is_empty()
        );
        assert!(
            n.observe(VERSION.replace(r#""SlimCorePIE""#, "{}").as_bytes())
                .is_err()
        );
        assert!(
            n.observe(
                VERSION
                    .replace(r#""messageId":7"#, r#""messageId":8,"messageId":9"#)
                    .as_bytes()
            )
            .is_err()
        );
        assert_eq!(n.version_request(), Some(7));
    }

    #[test]
    fn never_observe_replies_as_requests() {
        let mut n = Negotiation::default();
        for value in ["true", "false", "null"] {
            let reply = VERSION.replace(
                r#""messageId":7"#,
                &format!(r#""messageId":7,"wasSuccessful":{value}"#),
            );
            assert!(n.observe(reply.as_bytes()).unwrap().is_empty());
        }
        let reply = VERSION.replace(r#""message":"SlimCorePIE""#, r#""wasSuccessful":false"#);
        assert!(n.observe(reply.as_bytes()).unwrap().is_empty());
        assert_eq!(n.version_request(), None);
    }

    #[test]
    fn dispatch_and_release_are_scoped_to_the_handler_instance() {
        let mut n = Negotiation::default();
        let first = CallKey {
            instance_id: 1,
            call_object_id: 5,
        };
        let second = CallKey {
            instance_id: 2,
            ..first
        };
        let other = LEAVE
            .replace("LeaveCall", "EndCallForAll")
            .replace("Id\":1", "Id\":2");
        let events = n
            .observe(batch(&[LEAVE, &other, RELEASE]).as_bytes())
            .unwrap();
        assert!(
            events
                == [
                    Event::Call {
                        call: first,
                        action: CallAction::Leave
                    },
                    Event::Call {
                        call: second,
                        action: CallAction::EndForAll
                    },
                    Event::Handler {
                        instance_id: 1,
                        action: HandlerAction::Release
                    },
                ]
        );
        assert_eq!(n.last_call_action(first), None);
        assert_eq!(n.last_call_action(second), Some(CallAction::EndForAll));
    }

    #[test]
    fn bad_arguments_do_not_partially_commit_a_batch() {
        let mut n = Negotiation::default();
        for invalid in [
            RELEASE.replace("true", "false"),
            LEAVE.replace("messageId", "syncId"),
            LEAVE.replace("args_", "message"),
            LEAVE.replace(":5", ":-1"),
            LEAVE.replace(":5", ":4294967296"),
            LEAVE.replace(r#"{"instanceId":1,"callObjectId":5}"#, "[1,5]"),
            LEAVE.replace(
                r#""callObjectId":5"#,
                r#""callObjectId":5,"callObjectId":6"#,
            ),
        ] {
            assert!(
                n.observe(batch(&[VERSION, LEAVE, &invalid]).as_bytes())
                    .is_err()
            );
            assert_eq!(n.version_request(), None);
            assert!(n.calls.is_empty());
        }
    }

    #[test]
    fn repeated_keys_refresh_bounded_history() {
        let mut n = Negotiation::default();
        let observe = |n: &mut Negotiation, id: usize| {
            n.observe(LEAVE.replace(":5", &format!(":{id}")).as_bytes())
                .unwrap();
        };
        for id in 0..HISTORY {
            observe(&mut n, id);
        }
        observe(&mut n, 0);
        observe(&mut n, HISTORY);
        let call = |id| CallKey {
            instance_id: 1,
            call_object_id: id,
        };
        assert_eq!(n.calls.len(), HISTORY);
        assert_eq!(n.last_call_action(call(0)), Some(CallAction::Leave));
        assert_eq!(n.last_call_action(call(1)), None);
    }
}
