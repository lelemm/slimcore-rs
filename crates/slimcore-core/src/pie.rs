//! Read-only inspection of the PIE router inside SlimCoreVdi.dll
//! (ccc26cccfb598b581066b7c6b8bbefb866ce1bc709c329d125bb4363c48b1230).
//! No direct mapping between engine records and DVC payloads is assumed.
//! Classification follows 0x1809be8e8 -> 0x1809bf104 before full JSON parsing.

use serde::Deserialize;
use serde_json::value::RawValue;

const MESSAGE: &[u8] = br#"{"contentType":"app/pie","messageName":""#;
const BATCH: &[u8] =
    br#"{"contentType":"app/piebatch","messages":[{"contentType":"app/pie","messageName":""#;
const ID_REQUEST: &[u8] = br#"","isIdRequest":true,"#;
const SYNC: &[u8] = br#"","syncId":"#;

#[derive(Debug, PartialEq, Eq)]
pub enum Route<'a> {
    Message,
    /// Raw digits before the comma, preserving the scanner's behavior even for
    /// an empty slice. This prefix test alone cannot validate a JSON number.
    Sync(&'a [u8]),
    IdRequest,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Header<'a> {
    pub name: &'a [u8],
    /// Bytes before the last dot. Empty for unqualified names.
    pub namespace: &'a [u8],
    pub route: Route<'a>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unrecognized PIE prefix")]
    Prefix,
    #[error("unterminated PIE message name")]
    Name,
    #[error("invalid PIE syncId suffix")]
    Sync,
    #[error("malformed PIE batch")]
    Batch(#[from] serde_json::Error),
    #[error("malformed PIE audio command")]
    Audio(#[source] serde_json::Error),
}

/// Scan the leading bytes only. Like the engine, this stops at the first
/// literal quote, with no JSON escaping or whitespace normalization.
pub fn header(payload: &[u8]) -> Result<Header<'_>, Error> {
    let bytes = payload.strip_prefix(MESSAGE).ok_or(Error::Prefix)?;
    let end = bytes
        .iter()
        .position(|b| matches!(b, b'"' | 0))
        .ok_or(Error::Name)?;
    let (name, suffix) = bytes.split_at(end);
    if suffix[0] == 0 {
        return Err(Error::Name);
    }
    let namespace = &name[..name.iter().rposition(|b| *b == b'.').unwrap_or(0)];
    let route = if suffix.starts_with(ID_REQUEST) {
        Route::IdRequest
    } else if let Some(value) = suffix.strip_prefix(SYNC) {
        let digits = value.iter().take_while(|b| b.is_ascii_digit()).count();
        if value.get(digits) != Some(&b',') {
            return Err(Error::Sync);
        }
        Route::Sync(&value[..digits])
    } else {
        Route::Message
    };
    Ok(Header {
        name,
        namespace,
        route,
    })
}

/// 0x1809be204 compares the first 82 bytes. 0x1809be824 calls 0x1809c359c
/// and redispatches the members. We borrow each JSON value verbatim to keep
/// the scanner's ordering constraints and leave further dispatch to callers.
pub fn batch(payload: &[u8]) -> Result<Vec<&RawValue>, Error> {
    #[derive(Deserialize)]
    struct Batch<'a> {
        #[serde(borrow)]
        messages: Vec<&'a RawValue>,
    }
    if !payload.starts_with(BATCH) {
        return Err(Error::Prefix);
    }
    Ok(serde_json::from_slice::<Batch>(payload)?.messages)
}

/// Audio operations recovered from the engine dispatcher. Only feed complete
/// PIE records here after the enclosing transport has been identified.
#[derive(Deserialize, PartialEq, Eq)]
#[serde(tag = "messageName", content = "args_")]
pub enum AudioCommand {
    #[serde(rename = "SlimCorePIE.EngineSelectAudioDevices")]
    SelectDevices {
        microphone: Option<String>,
        speaker: Option<String>,
    },
    #[serde(rename = "SlimCorePIE.CallHandlerCallStartAudio")]
    Start(AudioTransition),
    #[serde(rename = "SlimCorePIE.CallHandlerCallStopAudio")]
    Stop(AudioTransition),
    #[serde(rename = "SlimCorePIE.CallHandlerCallMute")]
    Mute {
        #[serde(flatten)]
        call: CallKey,
        mute: bool,
        #[serde(rename = "causeId")]
        cause_id: Option<String>,
    },
    #[serde(rename = "SlimCorePIE.CallHandlerCallMuteSpeaker")]
    MuteSpeaker {
        #[serde(flatten)]
        call: CallKey,
        mute: bool,
    },
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CallKey {
    pub instance_id: u32,
    pub call_object_id: u32,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioTransition {
    #[serde(flatten)]
    pub call: CallKey,
    pub is_local: Option<bool>,
    pub negotiation_tag: Option<String>,
}

/// Ignore unrelated methods. Invalid known commands never produce a device action.
/// IDs use the nonnegative subset of the two observed 32-bit fields.
pub fn audio_command(record: &[u8]) -> Result<Option<AudioCommand>, Error> {
    let header = header(record)?;
    match header.name {
        b"SlimCorePIE.EngineSelectAudioDevices"
        | b"SlimCorePIE.CallHandlerCallStartAudio"
        | b"SlimCorePIE.CallHandlerCallStopAudio"
        | b"SlimCorePIE.CallHandlerCallMute"
        | b"SlimCorePIE.CallHandlerCallMuteSpeaker" => serde_json::from_slice(record)
            .map(Some)
            .map_err(Error::Audio),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_batch_members_without_reserializing() {
        let input = br#"{"contentType":"app/piebatch","messages":[{"contentType":"app/pie","messageName":"a.b.c","syncId":42,"arg":0},{"contentType":"app/pie","messageName":"version","isIdRequest":true,"arg":1}]}"#;
        let records = batch(input).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(
            header(records[0].get().as_bytes()).unwrap(),
            Header {
                name: b"a.b.c",
                namespace: b"a.b",
                route: Route::Sync(b"42"),
            }
        );
        // 0x1809bd414 compares "instance", "check/method", "version".
        // Argument shapes and results of these methods are still unverified.
        assert_eq!(
            header(records[1].get().as_bytes()).unwrap(),
            Header {
                name: b"version",
                namespace: b"",
                route: Route::IdRequest,
            }
        );
        assert!(batch(&input[..input.len() - 1]).is_err());
    }

    #[test]
    fn exact_prefix_and_suffix_boundaries() {
        assert_eq!(
            (MESSAGE.len(), BATCH.len(), ID_REQUEST.len(), SYNC.len()),
            (40, 82, 21, 11)
        );
        assert!(matches!(header(b"{}"), Err(Error::Prefix)));
        assert!(matches!(header(MESSAGE), Err(Error::Name)));
        assert!(matches!(
            header(br#"{"contentType":"app/pie","messageName":"a","syncId":4}"#),
            Err(Error::Sync)
        ));
        assert_eq!(
            header(br#"{"contentType":"app/pie","messageName":"a", "syncId":4,"arg":0}"#)
                .unwrap()
                .route,
            Route::Message
        );
    }
}
