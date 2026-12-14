//! Offline PIE CallHandler dispatch and request/reply tracking, one engine per
//! [Signaling]. No service calls, generated replies, or media readiness signals.
//!
//! SlimCoreVdi.dll 2026.42.1.17 (5bfe2087): 0x180089e50 and 0x180084bfc
//! look up the handler before creating session parameters. The former accepts
//! an empty callGuid and generates a UUID internally. 0x180971b84 writes a
//! successful envelope, 0x180971760 a failed one. Start/Join serializers
//! (0x180129780 -> 0x1801b5508 -> 0x18016817c) write a u32 value. The other
//! five (0x180129610 -> 0x1801b6880) write only common fields. Both paths
//! include 0x180167c68 -> 0x18016665c, so even success can carry an error.
//!
//! All five call executors (0x180080834, 0x18007e618, 0x18008b9bc,
//! 0x180085188, 0x1800839a4) also look up the instance via 0x180125ae4.
//! No requirement to start an outgoing session before answering is inferred.
//!
//! Strict subset: named JSON fields, integer IDs, no numeric coercions.
//! Unprojected extensions are ignored. Keep opaque strings out of logs.

use crate::pie::{self, CallKey};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid signaling envelope or arguments")]
    Invalid,
    #[error("handler not acquired")]
    NoHandler,
    #[error("duplicate pending signaling request")]
    Duplicate,
    #[error("signaling reply has no matching request")]
    Unmatched,
    #[error("local signaling tracking capacity reached")]
    Capacity,
}

// 0x1802e5580 dispatches through converters that throw for unknown codes.
// Keep wire numbers: the converter ranges establish no variant names.
fn optional_enum<'de, D: serde::Deserializer<'de>, const MAX: i32>(
    d: D,
) -> Result<Option<i32>, D::Error> {
    match Option::<i32>::deserialize(d)? {
        Some(n) if !(0..=MAX).contains(&n) => {
            Err(serde::de::Error::custom("invalid signaling enum"))
        }
        value => Ok(value),
    }
}

fn answer_media_type<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
    optional_enum::<_, 2>(d)?.ok_or_else(|| serde::de::Error::custom("missing answer media type"))
}

// 0x180184cec. All optional. Only project media and call control settings.
// Deliberately skip credentials, meeting data and opaque application metadata.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallProperties {
    #[serde(default, deserialize_with = "optional_enum::<_, 4>")] // 0x18004dc24
    pub audio_direction: Option<i32>,
    #[serde(default, deserialize_with = "optional_enum::<_, 4>")] // 0x18004dc24
    pub video_direction: Option<i32>,
    #[serde(default, deserialize_with = "optional_enum::<_, 4>")] // 0x18004dc24
    pub screenshare_direction: Option<i32>,
    #[serde(default, deserialize_with = "optional_enum::<_, 4>")] // 0x18004dc24
    pub datachannel_direction: Option<i32>,
    pub is_video_enabled: Option<bool>,
    pub is_go_live: Option<bool>,
    pub is_hostless: Option<bool>,
    #[serde(default, deserialize_with = "optional_enum::<_, 2>")] // 0x180053344
    pub target_application_type: Option<i32>,
    #[serde(default, deserialize_with = "optional_enum::<_, 1>")] // 0x180050e0c
    pub connection_type: Option<i32>,
    #[serde(default, deserialize_with = "optional_enum::<_, 2>")] // 0x180051a24
    pub invitation_type: Option<i32>,
    pub max_video_channels: Option<u32>,
    pub max_vbss_channels: Option<u32>,
    /// Both Start and Join use 1 if absent.
    #[serde(default, deserialize_with = "optional_enum::<_, 12>")] // 0x180051cc4
    pub media_peer_type: Option<i32>,
    pub mute_flags: Option<u32>,
    pub negotiation_tag: Option<String>,
    pub routing_flags: Option<Vec<String>>,
    pub preheat_flags: Option<u32>,
    pub media_configuration_json: Option<String>,
    pub media_state_configuration_json: Option<String>,
    pub endpoint_behaviors: Option<String>,
    pub client_endpoint_capabilities: Option<u32>,
    pub cause_id: Option<String>,
    pub referenced_call_id: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub call_guid: String,
    pub participant_list: Vec<String>,
    #[serde(default, deserialize_with = "optional_object")]
    pub call_properties: Option<Box<CallProperties>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Join {
    pub join_context: String,
    #[serde(deserialize_with = "required_object")]
    pub call_properties: Box<CallProperties>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub call_object_id: u32,
    pub is_video_enabled: Option<bool>,
    pub endpoint_behaviors: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Accept {
    pub call_object_id: u32,
    /// 0x18007e618 -> 0x1800508d8
    #[serde(deserialize_with = "answer_media_type")]
    pub answer_media_type: i32,
    pub endpoint_behaviors: Option<String>,
    pub client_endpoint_capabilities: Option<u32>,
    pub mute_flags: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub call_object_id: u32,
    pub update_call_state_options_json: String,
    pub cause_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Terminate {
    pub call_object_id: u32,
    /// 0x180085188 and 0x1800839a4 -> 0x1800515d4, default 0.
    #[serde(default, deserialize_with = "optional_enum::<_, 1>")]
    pub endpoint_scope: Option<i32>,
    pub cause_id: Option<String>,
    pub client_sub_code: Option<u32>,
    pub client_phrase: Option<String>,
}

pub enum Command {
    Start(Start),
    Join(Join),
    Answer(Answer),
    Accept(Accept),
    UpdateState(UpdateState),
    Leave(Terminate),
    EndForAll(Terminate),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Method {
    Start,
    Join,
    Answer,
    Accept,
    UpdateState,
    Leave,
    EndForAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Correlation {
    pub method: Method,
    pub message_id: u32,
    pub sync_id: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorCause {
    pub code: i32,
    pub sub_code: i32,
}

pub enum Outcome {
    SessionValue(u32),
    Acknowledged,
    HandlerError {
        error: Option<String>,
        cause: Option<ErrorCause>,
    },
    EnvelopeError(String),
}

pub enum Record {
    Acquire {
        instance_id: u32,
        account_object_id: u32,
    },
    Release {
        instance_id: u32,
    },
    Request {
        id: Correlation,
        instance_id: u32,
        cache_generation: Option<i64>,
        command: Command,
    },
    Reply {
        id: Correlation,
        outcome: Outcome,
    },
}

// serde accepts positional arrays for structs by default. Check every named
// object before projecting fields. Never expose payload fragments via errors.
fn object<T: DeserializeOwned>(raw: &RawValue) -> Result<T, Error> {
    if !raw.get().starts_with('{') {
        return Err(Error::Invalid);
    }
    serde_json::from_str(raw.get()).map_err(|_| Error::Invalid)
}

fn required_object<'de, D: serde::Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<T, D::Error> {
    object(<&RawValue>::deserialize(d)?).map_err(serde::de::Error::custom)
}

fn optional_object<'de, D: serde::Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<&RawValue>::deserialize(d)?
        .map(object)
        .transpose()
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<'a> {
    #[serde(rename = "contentType")]
    _content: &'a str,
    #[serde(rename = "messageName")]
    _name: &'a str,
    #[serde(default)]
    is_event: bool,
    #[serde(default)]
    is_id_request: bool,
    message_id: Option<u32>,
    sync_id: Option<u32>,
    #[serde(default, deserialize_with = "success")]
    was_successful: Option<bool>,
    error_message: Option<String>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(rename = "args_")]
    flat_arguments: Option<&'a RawValue>,
}

// Explicit null must never turn a reply into a request.
fn success<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct Response {
    value: Option<u32>,
    error: Option<String>,
    #[serde(default, rename = "errorCause", deserialize_with = "optional_object")]
    cause: Option<ErrorCause>,
    args_: Option<serde::de::IgnoredAny>,
}

fn reply(env: Envelope, id: Correlation, ok: bool) -> Result<Outcome, Error> {
    if !ok {
        if env.message.is_some() {
            return Err(Error::Invalid);
        }
        return env
            .error_message
            .map(Outcome::EnvelopeError)
            .ok_or(Error::Invalid);
    }
    let body: Response = object(env.message.ok_or(Error::Invalid)?)?;
    if env.error_message.is_some() || body.args_.is_some() {
        return Err(Error::Invalid);
    }
    if body.error.is_some() || body.cause.is_some() {
        return Ok(Outcome::HandlerError {
            error: body.error,
            cause: body.cause,
        });
    }
    match (id.method, body.value) {
        (Method::Start | Method::Join, Some(value)) => Ok(Outcome::SessionValue(value)),
        (Method::Start | Method::Join, None) | (_, Some(_)) => Err(Error::Invalid),
        (_, None) => Ok(Outcome::Acknowledged),
    }
}

/// Decode one record. Unrelated methods and ID queries are ignored.
pub fn parse(record: &[u8]) -> Result<Option<Record>, Error> {
    let header = pie::header(record).map_err(|_| Error::Invalid)?;
    let Some(name) = header.name.strip_prefix(b"SlimCorePIE.CallHandler") else {
        return Ok(None);
    };
    let method = match name {
        b"Acquire" | b"Release" => None,
        b"StartSignalingSession" => Some(Method::Start),
        b"JoinSignalingSession" => Some(Method::Join),
        b"AnswerCall" => Some(Method::Answer),
        b"AcceptCall" => Some(Method::Accept),
        b"UpdateCallState" => Some(Method::UpdateState),
        b"LeaveCall" => Some(Method::Leave),
        b"EndCallForAll" => Some(Method::EndForAll),
        _ => return Ok(None),
    };
    let env: Envelope = serde_json::from_slice(record).map_err(|_| Error::Invalid)?;
    if env.is_id_request {
        return Ok(None);
    }
    if env.is_event != method.is_none() || env.flat_arguments.is_some() {
        return Err(Error::Invalid);
    }
    let id = match method {
        Some(method) => Some(Correlation {
            method,
            message_id: env.message_id.ok_or(Error::Invalid)?,
            sync_id: env.sync_id,
        }),
        None => None,
    };
    if let Some(ok) = env.was_successful {
        let id = id.ok_or(Error::Invalid)?;
        return Ok(Some(Record::Reply {
            id,
            outcome: reply(env, id, ok)?,
        }));
    }
    if env.error_message.is_some() {
        return Err(Error::Invalid);
    }
    #[derive(Deserialize)]
    struct Body<'a> {
        #[serde(borrow)]
        args_: &'a RawValue,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Common {
        instance_id: u32,
        #[serde(default, deserialize_with = "optional_object")]
        cache: Option<Cache>,
        account_object_id: Option<u32>,
    }
    // 0x180180b28 -> 0x18016b8a8 -> 0x180970e98. Projection only,
    // no cache synchronization or application of response changes.
    #[derive(Deserialize)]
    struct Cache {
        generation: i64,
    }
    let message = env.message.ok_or(Error::Invalid)?.get();
    if !message.starts_with('{') {
        return Err(Error::Invalid);
    }
    let body: Body = serde_json::from_str(message).map_err(|_| Error::Invalid)?;
    let args = body.args_;
    let common: Common = object(args)?;
    let instance_id = common.instance_id;
    let Some(id) = id else {
        return Ok(Some(if name == b"Acquire" {
            // 0x180180cac
            Record::Acquire {
                instance_id,
                account_object_id: common.account_object_id.ok_or(Error::Invalid)?,
            }
        } else {
            // 0x1801801c8
            Record::Release { instance_id }
        }));
    };
    // 0x1801841e0 -> 0x18017fe90 -> 0x180156b88 -> 0x18018f50c reads
    // participantList as an array of strings. 0x180182ad8 requires properties.
    let command = match id.method {
        Method::Start => Command::Start(object(args)?),
        Method::Join => Command::Join(object(args)?),
        Method::Answer => Command::Answer(object(args)?), // 0x180181530
        Method::Accept => Command::Accept(object(args)?), // 0x180180b90
        Method::UpdateState => Command::UpdateState(object(args)?), // 0x180184760
        Method::Leave => Command::Leave(object(args)?),   // 0x1801825a0
        Method::EndForAll => Command::EndForAll(object(args)?), // same reader
    };
    Ok(Some(Record::Request {
        id,
        instance_id,
        cache_generation: common.cache.map(|cache| cache.generation),
        command,
    }))
}

#[derive(Clone, Copy)]
struct Target {
    instance_id: u32,
    call_object_id: Option<u32>,
}

#[derive(Clone, Copy)]
struct Handler {
    account_object_id: u32,
    session: Option<(Correlation, u32)>,
}

// Local per-table limit. Never silently evict live requests.
const LIMIT: usize = 256;

/// Tracks handler ownership and outstanding invocations. Completed entries
/// reflect reply arrival order. A successful Leave/EndForAll acknowledgment
/// alone cannot establish that a remote call has ended. Use a new tracker on
/// reconnect. Peers must avoid reusing a correlation while a stale reply for
/// that exact key can still arrive.
#[derive(Default, Clone)]
pub struct Signaling {
    handlers: BTreeMap<u32, Handler>,
    pending: BTreeMap<Correlation, Target>,
    calls: BTreeMap<(u32, u32), Correlation>,
}

impl Signaling {
    pub fn account(&self, instance_id: u32) -> Option<u32> {
        self.handlers.get(&instance_id).map(|h| h.account_object_id)
    }

    /// Last successful Start/Join and opaque return value. No mapping to
    /// callObjectId is assumed.
    pub fn session(&self, instance_id: u32) -> Option<(Correlation, u32)> {
        self.handlers.get(&instance_id)?.session
    }

    pub fn last_acknowledged(&self, call: CallKey) -> Option<Correlation> {
        self.calls
            .get(&(call.instance_id, call.call_object_id))
            .copied()
    }

    pub fn is_pending(&self, id: Correlation) -> bool {
        self.pending.contains_key(&id)
    }

    /// Apply one complete PIE message or batch, in order, or roll back all
    /// changes on malformed or unmatched input. Only numeric metadata persists.
    pub fn ingest(&mut self, payload: &[u8]) -> Result<Vec<Record>, Error> {
        let (next, records) = self.preview(payload)?;
        *self = next;
        Ok(records)
    }

    pub(crate) fn preview(&self, payload: &[u8]) -> Result<(Self, Vec<Record>), Error> {
        let mut next = self.clone();
        let mut records = Vec::new();
        let mut process = |record: &[u8]| -> Result<(), Error> {
            if let Some(record) = parse(record)? {
                next.apply(&record)?;
                records.push(record);
            }
            Ok(())
        };
        if payload.starts_with(br#"{"contentType":"app/piebatch""#) {
            for member in pie::batch(payload).map_err(|_| Error::Invalid)? {
                process(member.get().as_bytes())?;
            }
        } else {
            process(payload)?;
        }
        Ok((next, records))
    }

    fn reset(&mut self, instance: u32) {
        self.handlers.remove(&instance);
        self.pending
            .retain(|_, target| target.instance_id != instance);
        self.calls.retain(|(id, _), _| *id != instance);
    }

    pub(crate) fn apply(&mut self, record: &Record) -> Result<(), Error> {
        match record {
            Record::Acquire {
                instance_id,
                account_object_id,
            } => {
                self.reset(*instance_id);
                if self.handlers.len() == LIMIT {
                    return Err(Error::Capacity);
                }
                self.handlers.insert(
                    *instance_id,
                    Handler {
                        account_object_id: *account_object_id,
                        session: None,
                    },
                );
            }
            Record::Release { instance_id } => self.reset(*instance_id),
            Record::Request {
                id,
                instance_id,
                command,
                ..
            } => {
                if !self.handlers.contains_key(instance_id) {
                    return Err(Error::NoHandler);
                }
                if self.pending.contains_key(id) {
                    return Err(Error::Duplicate);
                }
                if self.pending.len() == LIMIT {
                    return Err(Error::Capacity);
                }
                let call_object_id = match command {
                    Command::Start(_) | Command::Join(_) => None,
                    Command::Answer(a) => Some(a.call_object_id),
                    Command::Accept(a) => Some(a.call_object_id),
                    Command::UpdateState(a) => Some(a.call_object_id),
                    Command::Leave(a) | Command::EndForAll(a) => Some(a.call_object_id),
                };
                self.pending.insert(
                    *id,
                    Target {
                        instance_id: *instance_id,
                        call_object_id,
                    },
                );
            }
            Record::Reply { id, outcome } => {
                let target = self.pending.remove(id).ok_or(Error::Unmatched)?;
                let instance = target.instance_id;
                match outcome {
                    Outcome::SessionValue(value) => {
                        let handler = self.handlers.get_mut(&instance).ok_or(Error::NoHandler)?;
                        handler.session = Some((*id, *value));
                    }
                    Outcome::Acknowledged => {
                        let key = (instance, target.call_object_id.ok_or(Error::Invalid)?);
                        if self.calls.len() == LIMIT && !self.calls.contains_key(&key) {
                            return Err(Error::Capacity);
                        }
                        self.calls.insert(key, *id);
                    }
                    Outcome::HandlerError { .. } | Outcome::EnvelopeError(_) => {}
                }
            }
        }
        Ok(())
    }
}
