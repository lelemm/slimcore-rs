//! Ordered dispatch of complete, decoded engine records, one dispatcher per
//! operation. No channel I/O, device changes, readiness or success inference.
//!
//! In MsTeamsPluginAvd.dll (370a59ef), the fallback at 0x1800168e0 copies
//! the 16-byte input descriptor to 0x1800155d0, which forwards a copy to
//! an indirect receiver. This leaves direct PIE JSON on the DVC a hypothesis.
//! The descriptor establishes no wire prefix.

use crate::{
    identity::{self, Identity},
    negotiation::{self, Event, Negotiation},
    pie::{self, AudioRequest},
    signaling::{self, Signaling},
};
use serde::{Deserialize, de};

/// Local resource limits, independent of engine and transport versions.
pub const MAX_BYTES: usize = 1024 * 1024;
pub const MAX_RECORDS: usize = 256;
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid signaling transition")]
    Signaling(#[from] signaling::Error),
    #[error("PIE input exceeds byte limit")]
    InputLimit,
    #[error("PIE replies exceed byte limit")]
    ReplyLimit,
    #[error("invalid PIE text encoding")]
    Encoding(#[from] std::str::Utf8Error),
    #[error("invalid PIE record or oversized batch")]
    Json(#[from] serde_json::Error),
    #[error("invalid PIE framing or audio request")]
    Pie(#[from] pie::Error),
    #[error("invalid PIE negotiation request")]
    Negotiation(#[from] negotiation::Error),
}

/// An ID observation immediately precedes its optional serialized reply.
/// Audio and negotiation actions are requests, with no implied execution.
pub enum Action {
    Negotiation(Event),
    Reply(Vec<u8>),
    Audio(AudioRequest),
}

#[derive(Default)]
pub struct Dispatcher {
    negotiation: Negotiation,
}

impl Dispatcher {
    pub fn negotiation(&self) -> &Negotiation {
        &self.negotiation
    }

    /// Validate the entire input before consulting the engine. On failure
    /// no actions escape and negotiation history remains unchanged. Unknown
    /// methods, responses and unsupported sync routes produce no actions.
    pub fn dispatch(
        &mut self,
        payload: &[u8],
        engine: &impl Identity,
    ) -> Result<Vec<Action>, Error> {
        let actions = Self::validate(payload)?;
        self.finish(actions, engine)
    }

    /// Track both directions of a complete PIE exchange. Keep one tracker per
    /// dispatcher. A missed request or invalid reply rejects the entire batch.
    /// Neither history advances unless validation and reply generation succeed.
    pub fn dispatch_tracked(
        &mut self,
        payload: &[u8],
        engine: &impl Identity,
        tracker: &mut Signaling,
    ) -> Result<(Vec<Action>, Vec<signaling::Record>), Error> {
        let actions = Self::validate(payload)?;
        let (next, records) = tracker.preview(payload)?;
        let output = self.finish(actions, engine)?;
        *tracker = next;
        Ok((output, records))
    }

    fn validate(payload: &[u8]) -> Result<Vec<Action>, Error> {
        if payload.len() > MAX_BYTES {
            return Err(Error::InputLimit);
        }
        // serde_json can skip invalid UTF-8 in ignored extension values.
        let text = std::str::from_utf8(payload)?;
        let actions = if payload.starts_with(pie::BATCH) {
            serde_json::from_str::<Batch>(text)?.messages
        } else {
            parse(payload)?.into_iter().collect()
        };
        Ok(actions)
    }

    fn finish(
        &mut self,
        actions: Vec<Action>,
        engine: &impl Identity,
    ) -> Result<Vec<Action>, Error> {
        let mut remaining = MAX_REPLY_BYTES;
        let mut output = Vec::with_capacity(actions.len());
        for action in actions {
            let reply = match &action {
                Action::Negotiation(event) => identity::reply(event, engine)?,
                _ => None,
            };
            output.push(action);
            if let Some(bytes) = reply {
                remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or(Error::ReplyLimit)?;
                output.push(Action::Reply(bytes));
            }
        }
        for action in &output {
            if let Action::Negotiation(event) = action {
                self.negotiation.apply(event);
            }
        }
        Ok(output)
    }
}

// Validate complete JSON even for names the prefix scanners ignore. Presence
// of wasSuccessful, including null, marks a response on every route.
#[derive(Deserialize)]
struct Record<'a> {
    #[serde(rename = "contentType")]
    _content: &'a str,
    #[serde(rename = "messageName")]
    _name: &'a str,
    #[serde(default, rename = "wasSuccessful", deserialize_with = "present")]
    response: bool,
    // Also suppress misplaced syncId fields that the prefix scan misses.
    #[serde(default, rename = "syncId", deserialize_with = "present")]
    sync: bool,
}

fn present<'de, D: de::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    de::IgnoredAny::deserialize(d).map(|_| true)
}

fn parse(record: &[u8]) -> Result<Option<Action>, Error> {
    pie::header(record)?;
    let envelope: Record = serde_json::from_slice(record)?;
    if envelope.response || envelope.sync {
        return Ok(None);
    }
    if let Some(event) = negotiation::parse(record)? {
        return Ok(Some(Action::Negotiation(event)));
    }
    Ok(pie::audio_request(record)?.map(Action::Audio))
}

#[derive(Deserialize)]
struct Batch<'a> {
    #[serde(rename = "contentType")]
    _content: &'a str,
    #[serde(deserialize_with = "members")]
    messages: Vec<Action>,
}

// Limit members during decoding, including ignored records. Borrow their
// exact bytes so routing still observes field order and duplicate keys.
fn members<'de, D: de::Deserializer<'de>>(d: D) -> Result<Vec<Action>, D::Error> {
    struct Members;
    impl<'de> de::Visitor<'de> for Members {
        type Value = Vec<Action>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "at most {MAX_RECORDS} PIE records")
        }

        fn visit_seq<S: de::SeqAccess<'de>>(self, mut seq: S) -> Result<Vec<Action>, S::Error> {
            let mut actions = Vec::new();
            for _ in 0..MAX_RECORDS {
                let Some(raw) = seq.next_element::<&serde_json::value::RawValue>()? else {
                    return Ok(actions);
                };
                if let Some(action) = parse(raw.get().as_bytes()).map_err(de::Error::custom)? {
                    actions.push(action);
                }
            }
            if seq.next_element::<de::IgnoredAny>()?.is_some() {
                return Err(de::Error::invalid_length(MAX_RECORDS + 1, &self));
            }
            Ok(actions)
        }
    }
    d.deserialize_seq(Members)
}
