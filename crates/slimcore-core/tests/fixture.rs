#![cfg(feature = "fixture")]

use slimcore_core::{
    endpoint::Endpoint,
    fixture::{self, EchoReport},
    media::MediaResult,
    protocol::State,
    transport::ChannelEndpoint,
};

const ID: u32 = 19;

fn response(endpoint: &mut Endpoint) -> Vec<u8> {
    let message = endpoint.poll_outbound().unwrap().unwrap();
    assert_eq!(message.channel_id, ID);
    assert!(endpoint.poll_outbound().unwrap().is_none());
    message.payload
}

fn startup(endpoint: &mut Endpoint) -> MediaResult<()> {
    endpoint.open(ID)?;
    endpoint.receive(ID, &fixture::ping())?;
    assert_eq!(
        response(endpoint),
        br#"{"contentType":"scpie","messageName":"Pong","timestamp":42,"state":0}"#
    );
    endpoint.receive(ID, &fixture::vm_hello())?;
    assert_eq!(endpoint.state(), State::Loading);
    endpoint.receive(ID, &fixture::instance())?;
    let hello: serde_json::Value = serde_json::from_slice(&response(endpoint))?;
    assert_eq!(hello["messageName"], "ClientHello");
    assert_eq!(hello["requestId"], 7);
    assert_eq!(hello["version"], "hird-ci-only");
    endpoint.receive(ID, &fixture::instance())?;
    assert_eq!(response(endpoint), fixture::instance_reply());
    Ok(())
}

#[test]
fn complete_relay_payloads_and_offline_media() -> MediaResult<()> {
    for teardown in [true, false] {
        let (mut endpoint, controls) = fixture::controlled_endpoint();
        startup(&mut endpoint)?;
        for frame in [
            fixture::acquire(),
            fixture::begin(),
            fixture::ack(),
            fixture::start_audio(),
            fixture::leave(),
        ] {
            endpoint.receive(ID, &frame)?;
            assert!(endpoint.poll_outbound()?.is_none());
        }
        if teardown {
            endpoint.receive(ID, &fixture::goodbye())?;
            assert_eq!(endpoint.state(), State::Idle);
            assert_eq!(
                controls.verify_echo()?,
                EchoReport {
                    sent: 10,
                    received: 10,
                    heard: true
                }
            );
        } else {
            assert!(controls.verify_echo().is_err());
        }
        endpoint.close(ID)?;
    }
    Ok(())
}

#[test]
fn reject_non_fixture_startup_and_unmarked_engine_data() -> MediaResult<()> {
    let mut endpoint = fixture::endpoint();
    endpoint.open(ID)?;
    for input in [
        include_bytes!("fixtures/vmhello.json").as_slice(),
        br#"{"contentType":"scpie","messageName":"VMHello","requestId":7,"version":"hird-ci-only"}"#,
        br#"{"contentType":"scpie","messageName":"VMHello","requestId":7,"version":"2026.47.1.10","fixture":true}"#,
    ] {
        endpoint.receive(ID, input)?;
        assert!(endpoint.poll_outbound().is_err());
        assert_eq!(endpoint.state(), State::Idle);
    }
    endpoint.close(ID)?;
    startup(&mut endpoint)?;
    assert!(endpoint.receive(ID, br#"{"contentType":"app/pie","messageName":"instance","isIdRequest":true,"messageId":31,"message":null}"#).is_err());
    assert_eq!(endpoint.state(), State::Idle);
    Ok(())
}

#[test]
fn audio_requires_ack_and_no_reuse_of_recording() -> MediaResult<()> {
    let (mut endpoint, controls) = fixture::controlled_endpoint();
    startup(&mut endpoint)?;
    endpoint.receive(ID, &fixture::acquire())?;
    endpoint.receive(ID, &fixture::begin())?;
    assert!(endpoint.receive(ID, &fixture::start_audio()).is_err());
    endpoint.receive(ID, &fixture::vm_hello())?;
    assert!(endpoint.poll_outbound().is_err());
    assert!(controls.verify_echo().is_err());
    Ok(())
}
