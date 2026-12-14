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

#[test]
fn trace_preserves_order_across_teardown_without_peer_content() -> Result<(), OpeningError> {
    let mut ep = VoiceOpening::new();
    ep.open(10)?;
    ep.receive(10, PING)?;
    let pong = ep.poll_outbound()?.unwrap();
    let hello = br#"{"contentType":"scpie","messageName":"VMHello","version":"2026.47.1.1","requestId":123,"unknown":"PRIVATE_TEST_VALUE"}"#;
    ep.receive(10, hello)?;
    assert_eq!(ep.poll_close()?, Some(10));
    ep.close(10)?;
    let events: Vec<_> = ep.trace().copied().collect();
    assert_eq!(
        events.iter().map(|e| e.stage).collect::<Vec<_>>(),
        [
            Stage::Opened,
            Stage::Received(MessageClass::Ping),
            Stage::PongDequeued,
            Stage::Received(MessageClass::VmHello),
            Stage::EngineStartBlocked,
            Stage::CloseRequested,
            Stage::Closed
        ]
    );
    assert_eq!(events[2].bytes, pong.payload.len());
    assert_eq!(events[3].bytes, hello.len());
    assert!(events.windows(2).all(|w| w[0].elapsed <= w[1].elapsed));
    assert_eq!(events[4].outcome, Some(Outcome::EngineUnavailable));
    assert!(!format!("{events:?}").contains("PRIVATE_TEST_VALUE"));
    ep.open(10)?;
    assert_eq!(ep.trace().count(), 1);
    assert_eq!(ep.stats(), OpeningStats::default());
    Ok(())
}

#[test]
fn trace_is_bounded_even_when_heartbeat_replies_are_drained() -> Result<(), OpeningError> {
    let mut ep = VoiceOpening::new();
    ep.open(2)?;
    for _ in 0..100 {
        ep.receive(2, PING)?;
        ep.poll_outbound()?;
    }
    ep.close(2)?;
    assert_eq!(ep.poll_close()?, None);
    assert_eq!(ep.trace().count(), 64);
    assert_eq!(ep.dropped_events(), 138);
    assert_eq!(ep.trace().last().unwrap().stage, Stage::Closed);
    ep.open(2)?;
    assert_eq!(ep.dropped_events(), 0);
    Ok(())
}
