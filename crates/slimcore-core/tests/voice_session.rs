#![cfg(feature = "srtp")]
use slimcore_core::{
    codecs::{Offer, PacketTime, select_audio_for},
    connectivity::MediaRoute,
    media::{AudioFormat, MediaResult, Microphone, Speaker},
    negotiation::Negotiation,
    pie::{CallKey, audio_request},
    voice::{
        FRAME, MONO,
        network::{MAX_DATAGRAM, RtpConfig, RtpTransport, SrtpKey},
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

fn peer(
    duration: PacketTime,
    local: u8,
    remote: u8,
    meter: Rc<Cell<usize>>,
    outbound: SrtpKey<'_>,
    inbound: SrtpKey<'_>,
) -> MediaResult<VoiceSession> {
    let offer = Offer {
        payload_type: 111,
        encoding: "opus",
        clock_rate: 48000,
        channels: 2,
        fmtp: "",
        ptime_ms: Some(duration.millis()),
    };
    let config = RtpConfig {
        payload_type: select_audio_for(&[offer], duration)?,
        local_ssrc: local.into(),
        remote_ssrc: remote.into(),
        sequence: 12,
        timestamp: 300,
    };
    let transport = RtpTransport::aes128_gcm_for(config, outbound, inbound, duration)?;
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
    duplex(PacketTime::Ms10)?;
    duplex(PacketTime::Ms20)
}

fn duplex(duration: PacketTime) -> MediaResult<()> {
    let left = Rc::new(Cell::new(0));
    let right = Rc::new(Cell::new(0));
    #[cfg(feature = "keying")]
    let ((sa, a_keys), (sb, b_keys)) = slimcore_core::keying::localhost_sockets()?;
    #[cfg(feature = "keying")]
    let (mut route_a, mut route_b) = (
        MediaRoute::from_connected(sa, MAX_DATAGRAM)?,
        MediaRoute::from_connected(sb, MAX_DATAGRAM)?,
    );
    #[cfg(feature = "keying")]
    let keys = (
        a_keys.local(),
        a_keys.remote(),
        b_keys.local(),
        b_keys.remote(),
    );
    #[cfg(not(feature = "keying"))]
    let keys = {
        let synthetic = |key| SrtpKey {
            key,
            salt: &[0; 12],
        };
        (
            synthetic(&[1; 16]),
            synthetic(&[2; 16]),
            synthetic(&[2; 16]),
            synthetic(&[1; 16]),
        )
    };
    let mut a = peer(duration, 1, 2, left.clone(), keys.0, keys.1)?;
    let mut b = peer(duration, 2, 1, right.clone(), keys.2, keys.3)?;
    #[cfg(not(feature = "keying"))]
    let (mut route_a, mut route_b) = MediaRoute::pair(MAX_DATAGRAM)?;
    let start=audio_request(br#"{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCallStartAudio","messageId":8,"message":{"args_":{"instanceId":1,"callObjectId":5}}}"#)?.unwrap();
    assert!(a.apply(&start.command)? && b.apply(&start.command)?);
    let stride = u64::from(duration.millis()) / 10;
    let mut next_timestamp = 300;
    for tick in 0..16 {
        let now = Duration::from_millis(10 * tick);
        a.capture(Duration::ZERO, |data| {
            assert_eq!(
                u32::from_be_bytes(data[4..8].try_into().unwrap()),
                next_timestamp
            );
            next_timestamp += duration.samples() as u32;
            Ok(route_a.send(&data)?)
        })?;
        b.capture(Duration::ZERO, |data| Ok(route_b.send(&data)?))?;
        if (tick + 1) % stride == 0 {
            deliver(&mut route_a, &mut a, now)?;
            deliver(&mut route_b, &mut b, now)?;
        }
        a.play()?;
        b.play()?;
    }
    let played = 16 - 3 - (stride as usize - 1);
    assert_eq!((left.get(), right.get()), (played, played));
    assert_eq!(a.stats().unwrap().sent, 16 / stride);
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

fn deliver(route: &mut MediaRoute, session: &mut VoiceSession, now: Duration) -> MediaResult<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(data) = route.receive()? {
            return session.receive(data, now);
        }
        if std::time::Instant::now() >= deadline {
            return Err("local media timeout".into());
        }
        std::thread::yield_now();
    }
}
