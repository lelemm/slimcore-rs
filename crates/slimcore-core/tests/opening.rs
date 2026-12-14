#![cfg(feature = "voice")]
use slimcore_core::{transport::ChannelEndpoint, voice::opening::*};
const PING: &[u8] = br#"{"contentType":"scpie","messageName":"Ping","timestamp":42}"#;
#[test]
fn drain_before_close_and_reuse() -> Result<(), OpeningError> {
    let mut ep = VoiceOpening::new();
    ep.open(5)?;
    assert_eq!(ep.receive(4, PING), Err(OpeningError::WrongChannel));
    ep.receive(5, PING)?;
    ep.receive(5, include_bytes!("fixtures/vmhello.json"))?;
    assert_eq!(ep.stats().outcome, Some(Outcome::EngineUnavailable));
    assert_eq!(ep.poll_close()?, None);
    assert_eq!(
        ep.poll_outbound()?.unwrap().payload,
        br#"{"contentType":"scpie","messageName":"Pong","timestamp":42,"state":0}"#
    );
    assert!(ep.poll_outbound()?.is_none());
    assert_eq!(ep.poll_close()?, Some(5));
    assert_eq!(ep.poll_close()?, None);
    assert_eq!(ep.receive(5, PING), Err(OpeningError::Ended));
    ep.close(5)?;
    assert_eq!((ep.stats().received, ep.stats().sent), (2, 1));
    ep.open(5)?;
    assert_eq!(ep.stats(), OpeningStats::default());
    Ok(())
}
#[test]
fn local_failures_are_bounded() -> Result<(), OpeningError> {
    let mut ep = VoiceOpening::new();
    for (data,outcome) in [
        (vec![0;65537],Outcome::TooLarge),
        (b"opaque".to_vec(),Outcome::UnexpectedMessage),
        (br#"{"contentType":"scpie","messageName":"Ping","timestamp":false}"#.to_vec(),Outcome::Malformed),
        (br#"{"contentType":"scpie","messageName":"VMHello","version":"2024.1.0.0","requestId":1}"#.to_vec(),Outcome::UnsupportedVersion),
        (br#"{"contentType":"scpie","messageName":"VMGoodbye"}"#.to_vec(),Outcome::PeerGoodbye)
    ] {
        ep.open(1)?;
        ep.receive(1,&data)?;
        assert_eq!(ep.stats().outcome,Some(outcome));
        assert_eq!(ep.poll_close()?,Some(1));
        ep.close(1)?;
    }
    ep.open(2)?;
    for _ in 0..65 {
        ep.receive(2, PING)?;
    }
    assert_eq!(ep.stats().outcome, Some(Outcome::QueueFull));
    Ok(())
}
