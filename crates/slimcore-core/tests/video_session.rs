#![cfg(all(feature = "video", feature = "srtp"))]
use slimcore_core::{
    media::{MediaResult, PixelFormat, VideoFormat, VideoFrame},
    video::{
        Downlink, Packet, Uplink,
        network::{MAX_DATAGRAM, VideoTransport},
    },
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
            if let Some(packet) = rx.receive(&buf[..len])? {
                assert!(decoded.is_none());
                decoded = decoder.decode(packet)?;
            }
            count += 1;
            Ok(())
        })?;
        let image = decoded.ok_or("missing decoded image")?;
        assert_eq!(image.timestamp, timestamp);
        assert_eq!(image.rgba.len(), 320 * 240 * 4);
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
