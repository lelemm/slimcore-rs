#![cfg(feature = "platform-video")]

use slimcore_core::{
    media::{MediaResult, VideoFrame},
    video::{Decoder, DisplayFrame, Encoder, Packet},
};
use std::time::Duration;

// A test double for a platform API. No native codec or device required.
struct External;

impl Encoder for External {
    fn encode(&mut self, frame: VideoFrame) -> MediaResult<Option<Packet>> {
        if frame.bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(Packet {
            timestamp: frame.timestamp,
            bytes: vec![0, 0, 0, 1, 0x65, frame.bytes[0]],
        }))
    }
}

impl Decoder for External {
    fn decode_into(
        &mut self,
        packet: Packet,
        mut rgba: Vec<u8>,
    ) -> MediaResult<Option<DisplayFrame>> {
        let [0, 0, 0, 1, 0x65, value] = packet.bytes[..] else {
            return Err("unexpected test packet".into());
        };
        rgba.clear();
        for _ in 0..4 {
            rgba.extend_from_slice(&[value, value, value, 255]);
        }
        Ok(Some(DisplayFrame {
            timestamp: packet.timestamp,
            width: 2,
            height: 2,
            rgba,
        }))
    }
}

#[test]
fn external_traits_support_dynamic_dispatch_and_buffer_reuse() -> MediaResult<()> {
    let encoder: &mut dyn Encoder = &mut External;
    let decoder: &mut dyn Decoder = &mut External;
    let timestamp = Duration::from_nanos(33_333_333);
    let mut frame = VideoFrame {
        timestamp,
        bytes: Vec::new(),
    };
    assert!(encoder.encode(frame.clone())?.is_none());
    frame.bytes = vec![42, 42, 42, 42, 128, 128];
    let packet = encoder.encode(frame.clone())?.unwrap();
    let first = decoder.decode(packet)?.unwrap();
    let allocation = first.rgba.as_ptr();
    frame.bytes[0] = 95;
    let packet = encoder.encode(frame)?.unwrap();
    let second: slimcore_core::viewer::DisplayFrame =
        decoder.decode_into(packet, first.rgba)?.unwrap();
    assert_eq!(second.rgba.as_ptr(), allocation);
    assert_eq!(second.rgba, [95, 95, 95, 255].repeat(4));
    assert_eq!(second.timestamp, timestamp);
    Ok(())
}

#[cfg(feature = "video")]
#[test]
fn bundled_codecs_implement_the_same_traits() {
    fn encoder<T: Encoder>() {}
    fn decoder<T: Decoder>() {}
    encoder::<slimcore_core::video::Uplink>();
    decoder::<slimcore_core::video::Downlink>();
}
