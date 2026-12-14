#![cfg(feature = "srtp")]
use slimcore_core::{
    media::{AudioFormat, MediaResult, Microphone, Speaker},
    negotiation::Negotiation,
    pie::{CallKey, audio_request},
    voice::{
        FRAME, MONO,
        network::{RtpConfig, RtpTransport, SrtpKey},
        session::VoiceSession,
    },
};
use std::{cell::Cell, rc::Rc, time::Duration};

struct Tone;
impl Microphone for Tone {
    fn format(&self) -> AudioFormat {
        MONO
    }
    fn read(&mut self, _: Duration) -> MediaResult<Option<Vec<i16>>> {
        Ok(Some(
            (0..FRAME)
                .map(|i| (5000.0 * (i as f32 * 0.06).sin()) as i16)
                .collect(),
        ))
    }
}

struct Meter(Rc<Cell<usize>>);
impl Speaker for Meter {
    fn format(&self) -> AudioFormat {
        MONO
    }
    fn write(&mut self, pcm: &[i16]) -> MediaResult<()> {
        if pcm.iter().any(|v| v.unsigned_abs() > 100) {
            self.0.set(self.0.get() + 1);
        }
        Ok(())
    }
}

fn peer(local: u8, remote: u8, meter: Rc<Cell<usize>>) -> MediaResult<VoiceSession> {
    let config = RtpConfig {
        payload_type: 111,
        local_ssrc: local.into(),
        remote_ssrc: remote.into(),
        sequence: 12,
        timestamp: 300,
    };
    let a = [local; 16];
    let b = [remote; 16];
    let transport = RtpTransport::aes128_gcm(
        config,
        SrtpKey {
            key: &a,
            salt: &[0; 12],
        },
        SrtpKey {
            key: &b,
            salt: &[0; 12],
        },
    )?;
    Ok(VoiceSession::new(
        CallKey {
            instance_id: 1,
            call_object_id: 5,
        },
        Box::new(Tone),
        Box::new(Meter(meter)),
        transport,
    ))
}

#[test]
fn pie_start_to_duplex_srtp_and_scoped_leave() -> MediaResult<()> {
    let left = Rc::new(Cell::new(0));
    let right = Rc::new(Cell::new(0));
    let mut a = peer(1, 2, left.clone())?;
    let mut b = peer(2, 1, right.clone())?;
    let start=audio_request(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":8,"message":{"args_":{"instanceId":1,"callObjectId":5}}}"#)?.unwrap();
    assert!(a.apply(&start.command)? && b.apply(&start.command)?);
    for tick in 0..15 {
        let now = Duration::from_millis(10 * tick);
        a.capture(Duration::ZERO, |data| b.receive(&data, now))?;
        b.capture(Duration::ZERO, |data| a.receive(&data, now))?;
        a.play()?;
        b.play()?;
    }
    assert_eq!((left.get(), right.get()), (12, 12));
    let mut negotiation = Negotiation::default();
    for id in [4, 5] {
        let leave = format!(
            r#"{{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerLeaveCall","messageId":9,"message":{{"args_":{{"instanceId":1,"callObjectId":{id}}}}}}}"#
        );
        for event in negotiation.observe(leave.as_bytes())? {
            a.observe(&event);
        }
        assert_eq!(a.stats().is_some(), id == 4);
    }
    assert_eq!(a.capture(Duration::ZERO, |_| panic!())?, 0);
    assert!(!a.apply(&start.command)?);
    Ok(())
}
