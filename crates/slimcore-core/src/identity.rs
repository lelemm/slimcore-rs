//! PIE ID responses for a running engine. The engine supplies its actual
//! identity, namespace versions and implemented methods. Never derive these
//! from a VMHello version or from the list of recognized method names.
use crate::negotiation::{Event, IdRequest};
use serde::Serialize;

/// Return None when the engine cannot answer. A supported method lookup
/// with a negative result is distinct from an unavailable lookup facility.
pub trait Identity {
    fn instance(&self) -> Option<&str>;
    fn version(&self, namespace: &str) -> Option<f64>;
    fn has_method(&self, method: &str) -> Option<bool>;
}

#[derive(Serialize)]
#[serde(untagged)]
enum Value<'a> {
    Text(&'a str),
    Version(f64),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reply<'a> {
    content_type: &'static str,
    message_name: &'static str,
    is_id_request: bool,
    message_id: u32,
    was_successful: bool,
    message: Value<'a>,
}

/// Serialize a supported ID query in native field order without optional
/// host xProps. The 2026.47 check/method path writes a string, even for false.
pub fn reply(event: &Event, engine: &impl Identity) -> serde_json::Result<Option<Vec<u8>>> {
    let Event::IdRequest {
        message_id,
        request,
    } = event
    else {
        return Ok(None);
    };
    let (name, value) = match request {
        IdRequest::Instance => (
            "instance",
            engine.instance().filter(|s| !s.is_empty()).map(Value::Text),
        ),
        IdRequest::Version(namespace) => (
            "version",
            engine
                .version(namespace)
                .filter(|v| v.is_finite())
                .map(Value::Version),
        ),
        IdRequest::CheckMethod(method) => (
            "check/method",
            engine
                .has_method(method)
                .map(|supported| Value::Text(if supported { "true" } else { "false" })),
        ),
    };
    let Some(message) = value else {
        return Ok(None);
    };
    serde_json::to_vec(&Reply {
        content_type: "app/pie",
        message_name: name,
        is_id_request: true,
        message_id: *message_id,
        was_successful: true,
        message,
    })
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::negotiation::Negotiation;

    struct Fixture;
    impl Identity for Fixture {
        fn instance(&self) -> Option<&str> {
            Some("test")
        }
        fn version(&self, namespace: &str) -> Option<f64> {
            (namespace == "test").then_some(1.5)
        }
        fn has_method(&self, method: &str) -> Option<bool> {
            Some(method == "test.play")
        }
    }

    #[test]
    fn correlates_id_results_and_omits_unknown_versions() {
        let mut observation = Negotiation::default();
        for (name, body, expected) in [
            ("instance", "test", r#""test""#),
            ("version", "test", "1.5"),
            ("check/method", "test.play", r#""true""#),
            ("check/method", "test.other", r#""false""#),
            ("version", "unknown", ""),
        ] {
            let input = format!(
                r#"{{"contentType":"app/pie","messageName":"{name}","isIdRequest":true,"messageId":23,"message":"{body}"}}"#
            );
            let events = observation.observe(input.as_bytes()).unwrap();
            let output = reply(&events[0], &Fixture).unwrap();
            if expected.is_empty() {
                assert!(output.is_none());
            } else {
                let wire = format!(
                    r#"{{"contentType":"app/pie","messageName":"{name}","isIdRequest":true,"messageId":23,"wasSuccessful":true,"message":{expected}}}"#
                );
                assert_eq!(output.as_deref(), Some(wire.as_bytes()));
            }
        }
    }
}
