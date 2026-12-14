//! SCPie control records from MsTeamsPluginAvd.dll (SHA-256
//! 370a59efe39c45d61bc0fb99ca02eaa1695b55fcd5438b1317fb699609354d74).
//! Addresses refer to this PE's preferred image base. Fixtures are reconstructions.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::num::NonZeroU64;

// Dispatcher 0x1800168e0 compares 46, 43 and 48 bytes respectively at offset zero.
const HELLO: &[u8] = br#"{"contentType":"scpie","messageName":"VMHello""#;
const PING: &[u8] = br#"{"contentType":"scpie","messageName":"Ping""#;
const GOODBYE: &[u8] = br#"{"contentType":"scpie","messageName":"VMGoodbye""#;

/// 0x180060500 reads an unsigned int requestId and string version. Keep optional
/// deployment/configuration fields for the engine without acting on them here.
/// Typed options enforce integer milliseconds and booleans as local policy.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VmHello {
    pub request_id: u32,
    pub version: String,
    pub load_timeout_ms: Option<u64>,
    pub watchdog_timeout_ms: Option<u64>,
    pub slim_core_stop_timeout_ms: Option<u64>,
    pub rpc_connection_timeout_ms: Option<u64>,
    pub suspended_process_termination_timeout_ms: Option<u64>,
    pub supports_client_queue_overflow: Option<bool>,
    pub optimized_screen_share: Option<bool>,
    pub cloud_id: Option<String>,
    pub allow_browser_redirection: Option<bool>,
    pub enable_endpoint_prevent_screen_capture: Option<bool>,
    #[serde(flatten)]
    pub options: Map<String, Value>,
}

pub enum Incoming<'a> {
    Hello(VmHello),
    Ping(i64),
    Goodbye,
    Engine(&'a [u8]),
}

// Consume prefix keys through serde too, so duplicate envelope keys are rejected.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<T> {
    #[serde(rename = "contentType")]
    _content: String,
    #[serde(rename = "messageName")]
    _name: String,
    #[serde(flatten)]
    body: T,
}

#[derive(Deserialize)]
struct Ping {
    // 0x1800617f8 -> 0x18005e888, Boost JSON to_number<__int64>.
    timestamp: i64,
}

pub fn decode(payload: &[u8]) -> serde_json::Result<Incoming<'_>> {
    Ok(if payload.starts_with(HELLO) {
        Incoming::Hello(serde_json::from_slice::<Envelope<VmHello>>(payload)?.body)
    } else if payload.starts_with(PING) {
        Incoming::Ping(
            serde_json::from_slice::<Envelope<Ping>>(payload)?
                .body
                .timestamp,
        )
    } else if payload.starts_with(GOODBYE) {
        // Like 0x1800168e0, cancellation depends only on the prefix.
        Incoming::Goodbye
    } else {
        Incoming::Engine(payload)
    })
}

/// Observed branches at 0x18001677c. Names of the connection predicate's
/// outcomes are intentionally neutral until the virtual call is identified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Idle = 0,
    Loading = 1,
    ConnectedTrue = 2,
    ConnectedFalse = 3,
}

// Preserve insertion order of 0x180061674 and 0x18005fcc0.
pub(crate) fn pong(timestamp: i64, state: State) -> Vec<u8> {
    format!(
        r#"{{"contentType":"scpie","messageName":"Pong","timestamp":{timestamp},"state":{}}}"#,
        state as u8
    )
    .into_bytes()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(skip_serializing_if = "is_true")]
    pub screen_share_fallback: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub content_protection: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub content_protection_events: bool,
}

fn is_true(b: &bool) -> bool {
    *b
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn omit_caps(c: &Capabilities) -> bool {
    c.screen_share_fallback && !c.content_protection && !c.content_protection_events
}

/// Negotiated values from a successfully started engine and its host. No
/// assumed platform/vendor enumerations, version echo or default capabilities.
/// Success path of 0x18005efc0, with empty strings omitted by 0x1800615f4.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub platform: String,
    pub vdi_vendor: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rd_client_version: String,
    // Literal spelling in the plugin at 0x1800843c8.
    #[serde(
        rename = "rdClientProcuctName",
        skip_serializing_if = "String::is_empty"
    )]
    pub rd_client_product_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rd_client_process_name: String,
    pub rd_client_sandboxed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_os_version: String,
    #[serde(rename = "node_id", skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NonZeroU64>,
    pub version: String,
    #[serde(skip_serializing_if = "omit_caps")]
    pub caps: Capabilities,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plugin_version: String,
    pub sc_platform: String,
    pub is_seamless: bool,
}

pub(crate) fn client_hello(request_id: u32, info: &EngineInfo) -> serde_json::Result<Vec<u8>> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Reply<'a> {
        content_type: &'static str,
        message_name: &'static str,
        request_id: u32,
        #[serde(flatten)]
        info: &'a EngineInfo,
    }
    serde_json::to_vec(&Reply {
        content_type: "scpie",
        message_name: "ClientHello",
        request_id,
        info,
    })
}
