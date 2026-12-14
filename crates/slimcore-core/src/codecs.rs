//! Offline codec selection for one media stream at a time.
//!
//! SlimCoreVdi's answering path (`processOffer`) checks session data and
//! extracts media parameters from an SDP session. The engine also names a
//! failure when no codec is shared. These observations establish the boundary.
//! Selection rules below describe the local RTP implementations only.
//! This module neither parses the signaling envelope nor enables codec features.

use std::collections::BTreeMap;

/// A normalized RTP mapping plus the corresponding format parameters.
/// Use the encoding name alone, and omit the PT prefix from `fmtp`.
#[derive(Clone, Copy, Debug)]
pub struct Offer<'a> {
    pub payload_type: u8,
    pub encoding: &'a str,
    pub clock_rate: u32,
    /// RTP mapping channels (use 1 for video), independent of PCM channels.
    pub channels: u8,
    pub fmtp: &'a str,
    /// Effective audio packet duration, when specified.
    pub ptime_ms: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    #[error("invalid RTP payload type {0}")]
    InvalidPayloadType(u8),
    #[error("ambiguous RTP payload type {0}")]
    DuplicatePayloadType(u8),
    #[error("no compatible codec in this stream")]
    NoCommonCodec,
    #[error("unsupported local H.264 profile or level")]
    InvalidLocalProfile,
}

// Validate the whole mapping before returning a PT. A later entry could
// otherwise redefine it, even when its encoding is unsupported.
fn select(offers: &[Offer<'_>], compatible: impl Fn(&Offer<'_>) -> bool) -> Result<u8, CodecError> {
    let mut seen = [false; 128];
    for offer in offers {
        let pt = offer.payload_type;
        let slot = seen
            .get_mut(usize::from(pt))
            .ok_or(CodecError::InvalidPayloadType(pt))?;
        if *slot {
            return Err(CodecError::DuplicatePayloadType(pt));
        }
        *slot = true;
    }
    offers
        .iter()
        .find(|offer| (96..=127).contains(&offer.payload_type) && compatible(offer))
        .map(|offer| offer.payload_type)
        .ok_or(CodecError::NoCommonCodec)
}

// Closed subset. Never ignore an unknown restriction or resolve duplicates
// by taking whichever value appears first.
fn parameters(fmtp: &str) -> Option<BTreeMap<String, &str>> {
    if fmtp.len() > 1024 || fmtp.bytes().any(|b| !matches!(b, b' '..=b'~' | b'\t')) {
        return None;
    }
    let mut params = BTreeMap::new();
    let fmtp = fmtp.trim();
    if !fmtp.is_empty() {
        for pair in fmtp.split(';') {
            let (key, value) = pair.split_once('=')?;
            if params
                .insert(key.trim().to_ascii_lowercase(), value.trim())
                .is_some()
            {
                return None;
            }
        }
    }
    Some(params)
}

/// Select the first compatible dynamic PT for mono 10 ms Opus. RFC 7587
/// uses a two-channel RTP mapping even for mono. The caller must negotiate
/// 10 ms in the answer and enforce it on receive if the offer omits ptime.
pub fn select_audio(offers: &[Offer<'_>]) -> Result<u8, CodecError> {
    select_audio_for(offers, PacketTime::Ms10)
}

/// Fixed Opus packet duration for both directions of a negotiated stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketTime {
    Ms10,
    Ms20,
}

impl PacketTime {
    pub const fn millis(self) -> u16 {
        match self {
            Self::Ms10 => 10,
            Self::Ms20 => 20,
        }
    }

    pub const fn samples(self) -> usize {
        self.millis() as usize * 48
    }
}

/// The caller must confirm the selected duration in the answer.
pub fn select_audio_for(offers: &[Offer<'_>], duration: PacketTime) -> Result<u8, CodecError> {
    let ms = duration.millis();
    select(offers, |o| {
        o.encoding.eq_ignore_ascii_case("opus")
            && o.clock_rate == 48_000
            && o.channels == 2
            && o.ptime_ms.is_none_or(|n| n == ms)
            && parameters(o.fmtp).is_some_and(|params| {
                params.into_iter().all(|(key, value)| match key.as_str() {
                    "stereo" | "sprop-stereo" | "cbr" | "usedtx" => value == "0",
                    // FEC is optional. The receiver decodes the primary audio.
                    "useinbandfec" => matches!(value, "0" | "1"),
                    "minptime" | "maxptime" => {
                        value.bytes().all(|b| b.is_ascii_digit())
                            && value.parse::<u16>().is_ok_and(|limit| {
                                if key == "minptime" {
                                    (1..=ms).contains(&limit)
                                } else {
                                    limit >= ms
                                }
                            })
                    }
                    _ => false,
                })
            })
    })
}

// Match only profile_idc 66 Baseline and Constrained Baseline. The low
// bits (including the special Level 1b flag) are outside this subset.
fn baseline([profile, flags, level]: [u8; 3]) -> Option<(bool, u8)> {
    (profile == 0x42
        && flags & 0x1f == 0
        && matches!(level, 10..=13 | 20..=22 | 30..=32 | 40..=42 | 50..=52))
    .then_some((flags & 0x40 != 0, level))
}

/// Select the first compatible dynamic H.264 PT for single NAL and FU-A
/// transport. Pass the three bytes following the local SPS NAL header.
/// Require an explicit matching subprofile and enough level for the encoder.
/// Answer with the local level. Mode 1 also permits aggregation, which our
/// receiver cannot handle, so peers must separately agree to avoid STAP-A.
pub fn select_video(
    offers: &[Offer<'_>],
    local_profile_level_id: [u8; 3],
) -> Result<u8, CodecError> {
    let (constrained, level) =
        baseline(local_profile_level_id).ok_or(CodecError::InvalidLocalProfile)?;
    select(offers, |o| {
        if !o.encoding.eq_ignore_ascii_case("H264")
            || o.clock_rate != 90_000
            || o.channels != 1
            || o.ptime_ms.is_some()
        {
            return false;
        }
        let Some(mut params) = parameters(o.fmtp) else {
            return false;
        };
        if params.remove("packetization-mode") != Some("1")
            || !matches!(
                params.remove("level-asymmetry-allowed"),
                None | Some("0" | "1")
            )
        {
            return false;
        }
        let Some(id) = params.remove("profile-level-id") else {
            return false;
        };
        if !params.is_empty() || id.len() != 6 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let Ok([_, profile, flags, limit]) = u32::from_str_radix(id, 16).map(u32::to_be_bytes)
        else {
            return false;
        };
        baseline([profile, flags, limit])
            .is_some_and(|(remote, max)| remote == constrained && level <= max)
    })
}
