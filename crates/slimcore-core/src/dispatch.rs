//! Ordered dispatch of complete, decoded engine records, one dispatcher per
//! operation. No channel I/O, device changes, readiness or success inference.
//!
//! In MsTeamsPluginAvd.dll (370a59ef), the fallback at 0x1800168e0 copies
//! the 16-byte input descriptor to 0x1800155d0, which forwards a copy to
//! an indirect receiver. See docs/DVC-FRAMING.md for engine routing.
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
        records(payload)?
            .into_iter()
            .filter_map(|raw| parse(raw).transpose())
            .collect()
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

pub(crate) fn parse(record: &[u8]) -> Result<Option<Action>, Error> {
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

pub(crate) fn records(payload: &[u8]) -> Result<Vec<&[u8]>, Error> {
    if payload.len() > MAX_BYTES {
        return Err(Error::InputLimit);
    }
    let text = std::str::from_utf8(payload)?;
    if payload.starts_with(pie::BATCH) {
        Ok(serde_json::from_str::<Batch>(text)?.messages)
    } else {
        Ok(vec![payload])
    }
}

#[derive(Deserialize)]
struct Batch<'a> {
    #[serde(rename = "contentType")]
    _content: &'a str,
    #[serde(deserialize_with = "members")]
    messages: Vec<&'a [u8]>,
}

// Limit members during decoding, including ignored records. Borrow their
// exact bytes so routing still observes field order and duplicate keys.
fn members<'de, D: de::Deserializer<'de>>(d: D) -> Result<Vec<&'de [u8]>, D::Error> {
    struct Members;
    impl<'de> de::Visitor<'de> for Members {
        type Value = Vec<&'de [u8]>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "at most {MAX_RECORDS} PIE records")
        }

        fn visit_seq<S: de::SeqAccess<'de>>(self, mut seq: S) -> Result<Vec<&'de [u8]>, S::Error> {
            let mut records = Vec::new();
            for _ in 0..MAX_RECORDS {
                let Some(raw) = seq.next_element::<&serde_json::value::RawValue>()? else {
                    return Ok(records);
                };
                records.push(raw.get().as_bytes());
            }
            if seq.next_element::<de::IgnoredAny>()?.is_some() {
                return Err(de::Error::invalid_length(MAX_RECORDS + 1, &self));
            }
            Ok(records)
        }
    }
    d.deserialize_seq(Members)
}
