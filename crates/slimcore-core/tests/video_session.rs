#![cfg(all(feature = "video", feature = "srtp"))]
use slimcore_core::{
    avsync::{Stream, Timeline},
    media::{MediaResult, PixelFormat, VideoFormat, VideoFrame},
    video::playout::Playout,
    video::{
        Downlink, Packet, Uplink,
        network::{MAX_DATAGRAM, VideoTransport},
    },
    viewer::{Presentation, Viewer},
    voice::network::{RtpConfig, SrtpKey},
};
use std::{net::UdpSocket, time::Duration};

fn peer(local: u8, remote: u8) -> MediaResult<VideoTransport> {
    let config = RtpConfig {
        payload_type: 100,
        local_ssrc: local.into(),
        remote_ssrc: remote.into(),
        sequence: u16::MAX - 1,
        timestamp: u32::MAX - 20,
    };
    VideoTransport::new(
        config,
        SrtpKey {
            key: &[local; 16],
            salt: &[0; 12],
        },
        SrtpKey {
            key: &[remote; 16],
            salt: &[0; 12],
        },
    )
}

#[test]
fn synthetic_camera_to_rgba_over_encrypted_udp() -> MediaResult<()> {
    let mut tx = peer(1, 2)?;
    let mut rx = peer(2, 1)?;
    let a = UdpSocket::bind("127.0.0.1:0")?;
    let b = UdpSocket::bind("127.0.0.1:0")?;
    a.connect(b.local_addr()?)?;
    b.connect(a.local_addr()?)?;
    b.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut encoder = Uplink::new(VideoFormat {
        width: 320,
        height: 240,
        frame_rate_num: 25,
        frame_rate_den: 1,
        pixel_format: PixelFormat::I420,
    })?;
    let mut decoder = Downlink::new()?;
    let mut viewer = Viewer::new(std::sync::Arc::new(|| {}));
    let mut playout = Playout::new(viewer.start(1).unwrap());
    let latency = Duration::from_millis(30);
    let mut timeline = Timeline::new(
        Duration::ZERO,
        Duration::ZERO,
        latency,
        Duration::from_millis(20),
    );
    timeline.anchor(Stream::Video, u32::MAX - 20, Duration::ZERO)?;
    timeline.anchor(Stream::Audio, 0, Duration::ZERO)?;
    let mut allocation = None;
    let mut count = 0;
    for i in 0..2 {
        let timestamp = Duration::from_millis(i * 40);
        let bytes = (0..320 * 240 * 3 / 2)
            .map(|j| ((j % 320) / 8 * 6 + (j / 320) % 10) as u8)
            .collect();
        let frame = encoder.encode(VideoFrame { timestamp, bytes })?.unwrap();
        let mut decoded = None;
        tx.send(&frame, |data| {
            assert!(data.len() <= MAX_DATAGRAM);
            a.send(data)?;
            let mut buf = [0; MAX_DATAGRAM + 1];
            let len = b.recv(&mut buf)?;
            if let Some((rtp, packet)) = rx.receive_timed(&buf[..len])? {
                assert!(decoded.is_none());
                let frame = decoder
                    .decode_into(packet, playout.take_buffer())?
                    .ok_or("decoder skipped picture")?;
                decoded = Some((rtp, frame));
            }
            count += 1;
            Ok(())
        })?;
        let (rtp, frame) = decoded.ok_or("missing decoded image")?;
        assert_eq!(timeline.observe_pair((i * 1920) as u32, rtp)?, 0);
        playout.submit(rtp, frame);
        assert_eq!(playout.poll(&timeline, timestamp)?, Some(latency));
        assert_eq!(playout.poll(&timeline, timestamp + latency)?, None);
        let Some(Presentation::Frame(image)) = viewer.take() else {
            panic!("missing presentation")
        };
        assert_eq!(
            image.rgba.as_ptr(),
            *allocation.get_or_insert(image.rgba.as_ptr())
        );
        assert_eq!(image.timestamp, timestamp);
        assert_eq!(image.rgba.len(), 320 * 240 * 4);
        viewer.recycle(1, image.rgba);
    }
    assert!(count > 4);
    Ok(())
}

#[test]
fn dropped_fragment_discards_only_affected_picture() -> MediaResult<()> {
    let mut tx = peer(3, 4)?;
    let mut rx = peer(4, 3)?;
    let mut bytes = vec![0, 0, 0, 1, 0x65];
    bytes.resize(3200, 17);
    for i in 0..2 {
        let mut datagrams = Vec::new();
        tx.send(
            &Packet {
                timestamp: Duration::from_millis(i * 40),
                bytes: bytes.clone(),
            },
            |d| {
                datagrams.push(d.to_vec());
                Ok(())
            },
        )?;
        assert_eq!(datagrams.len(), 3);
        assert!(rx.receive(&datagrams[0])?.is_none());
        assert!(rx.receive(&datagrams[0]).is_err());
        if i == 1 {
            assert!(rx.receive(&datagrams[1])?.is_none());
        }
        let frame = rx.receive(&datagrams[2])?;
        if i == 0 {
            assert!(frame.is_none());
        } else {
            assert_eq!(frame.unwrap().bytes, bytes);
        }
    }
    Ok(())
}
