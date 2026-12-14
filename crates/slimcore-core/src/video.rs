//! Synchronous video on a media worker. One ordered Baseline H.264 Annex B
//! access unit per packet, with no B frames or application-side frame queue.
//! Create a fresh pair for each stream. Loss recovery,
//! orientation and presentation belong to the caller.

#[cfg(feature = "srtp")]
pub mod network;
pub mod playout;

use crate::media::{Camera, MediaResult, PixelFormat, VideoFormat, VideoFrame};
use openh264::{
    OpenH264API, Timestamp,
    decoder::Decoder,
    encoder::{
        BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
    },
    formats::{RgbSliceU8, YUVBuffer, YUVSource},
};
use std::time::Duration;
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

const MAX_BYTES: usize = 4 * 1024 * 1024;

fn check_size(width: usize, height: usize) -> MediaResult<()> {
    if !(16..=1920).contains(&width.max(height))
        || !(16..=1080).contains(&width.min(height))
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
    {
        return Err(
            "expected even video dimensions from 16x16 through 1920x1080 or portrait".into(),
        );
    }
    Ok(())
}

/// One complete access unit. Timestamp is relative to stream start.
pub struct Packet {
    pub timestamp: Duration,
    pub bytes: Vec<u8>,
}

/// Tightly packed RGBA8, top row first, in source orientation.
pub struct DisplayFrame {
    pub timestamp: Duration,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct Uplink {
    encoder: Encoder,
    format: VideoFormat,
    last: Option<Duration>,
}

impl Uplink {
    pub fn new(format: VideoFormat) -> MediaResult<Self> {
        check_size(format.width as usize, format.height as usize)?;
        let fps = format.frame_rate_num as f32 / format.frame_rate_den as f32;
        if !(1.0..=60.0).contains(&fps) || format.pixel_format == PixelFormat::Nv12 {
            return Err("expected MJPEG or I420 at 1-60 fps".into());
        }
        let config = EncoderConfig::new()
            .profile(Profile::Baseline)
            .max_frame_rate(FrameRate::from_hz(fps))
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(2_000_000))
            .skip_frames(true)
            .intra_frame_period(IntraFramePeriod::from_num_frames((fps * 2.0).ceil() as u32));
        Ok(Self {
            encoder: Encoder::with_api_config(OpenH264API::from_source(), config)?,
            format,
            last: None,
        })
    }

    /// Read at most one frame. The timeout applies to the read only.
    pub fn capture(
        &mut self,
        camera: &mut dyn Camera,
        timeout: Duration,
    ) -> MediaResult<Option<Packet>> {
        if camera.format() != self.format {
            return Err("camera format changed".into());
        }
        match camera.read(timeout)? {
            Some(frame) => self.encode(frame),
            None => Ok(None),
        }
    }

    /// Stale frames and frames skipped by rate control return None.
    pub fn encode(&mut self, frame: VideoFrame) -> MediaResult<Option<Packet>> {
        let VideoFrame { timestamp, bytes } = frame;
        if self.last.is_some_and(|last| timestamp <= last) {
            return Ok(None);
        }
        let millis = i64::try_from(timestamp.as_millis())?;
        let width = self.format.width as usize;
        let height = self.format.height as usize;
        let image = match self.format.pixel_format {
            PixelFormat::I420 if bytes.len() == width * height * 3 / 2 => {
                YUVBuffer::from_vec(bytes, width, height)
            }
            PixelFormat::Mjpeg if bytes.len() <= MAX_BYTES => {
                let opts = DecoderOptions::default()
                    .set_max_width(width)
                    .set_max_height(height)
                    .jpeg_set_out_colorspace(ColorSpace::RGB);
                let mut jpeg = JpegDecoder::new_with_options(ZCursor::new(&bytes), opts);
                jpeg.decode_headers()?;
                let info = jpeg.info().ok_or("missing JPEG header")?;
                if (info.width as usize, info.height as usize) != (width, height) {
                    return Err("JPEG dimensions differ from negotiated format".into());
                }
                let rgb = jpeg.decode()?;
                if rgb.len() != width * height * 3 {
                    return Err("expected RGB JPEG output".into());
                }
                YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (width, height)))
            }
            _ => return Err("invalid capture format or frame length".into()),
        };
        let bytes = self
            .encoder
            .encode_at(&image, Timestamp::from_millis(millis as u64))?
            .to_vec();
        self.last = Some(timestamp);
        if bytes.len() > MAX_BYTES {
            return Err("encoded access unit too large".into());
        }
        Ok((!bytes.is_empty()).then_some(Packet { timestamp, bytes }))
    }
}

pub struct Downlink {
    decoder: Decoder,
    last: Option<Duration>,
}

impl Downlink {
    pub fn new() -> MediaResult<Self> {
        Ok(Self {
            decoder: Decoder::new()?,
            last: None,
        })
    }

    /// Consume one complete access unit. Stale packets or units with no
    /// displayable image return None. Supply only the negotiated profile.
    pub fn decode(&mut self, packet: Packet) -> MediaResult<Option<DisplayFrame>> {
        self.decode_into(packet, Vec::new())
    }

    /// Reuse a viewer buffer after presentation. The decoder overwrites every pixel.
    pub fn decode_into(
        &mut self,
        packet: Packet,
        mut rgba: Vec<u8>,
    ) -> MediaResult<Option<DisplayFrame>> {
        let Packet { timestamp, bytes } = packet;
        if self.last.is_some_and(|last| timestamp <= last) {
            return Ok(None);
        }
        if bytes.len() > MAX_BYTES
            || !(bytes.starts_with(&[0, 0, 0, 1]) || bytes.starts_with(&[0, 0, 1]))
        {
            return Err("expected a bounded Annex B access unit".into());
        }
        let Some(image) = self.decoder.decode(&bytes)? else {
            return Ok(None);
        };
        let (width, height) = image.dimensions();
        check_size(width, height)?;
        let size = width * height * 4;
        if rgba.capacity() < size {
            rgba = vec![0; size];
        } else {
            rgba.resize(size, 0);
        }
        image.write_rgba8(&mut rgba);
        self.last = Some(timestamp);
        Ok(Some(DisplayFrame {
            timestamp,
            width: width as u32,
            height: height as u32,
            rgba,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: VideoFormat = VideoFormat {
        width: 160,
        height: 120,
        frame_rate_num: 30,
        frame_rate_den: 1,
        pixel_format: PixelFormat::I420,
    };

    fn red_i420(timestamp: Duration) -> VideoFrame {
        let pixels = (FORMAT.width * FORMAT.height) as usize;
        let mut bytes = vec![81; pixels];
        bytes.resize(pixels * 5 / 4, 90);
        bytes.resize(pixels * 3 / 2, 240);
        VideoFrame { timestamp, bytes }
    }

    fn check_red(image: DisplayFrame, timestamp: Duration) {
        assert_eq!(image.timestamp, timestamp);
        assert_eq!((image.width, image.height), (FORMAT.width, FORMAT.height));
        assert_eq!(
            image.rgba.len(),
            (FORMAT.width * FORMAT.height * 4) as usize
        );
        assert!(
            image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] > 190 && p[1] < 40 && p[2] < 40 && p[3] == 255)
        );
    }

    #[test]
    fn i420_roundtrip_preserves_time_and_discards_late_frames() -> MediaResult<()> {
        let mut up = Uplink::new(FORMAT)?;
        let mut down = Downlink::new()?;
        for index in 0..4 {
            let timestamp = Duration::from_nanos(index * 33_333_333);
            let packet = up.encode(red_i420(timestamp))?.unwrap();
            assert!(packet.bytes.starts_with(&[0, 0, 0, 1]));
            let duplicate = Packet {
                timestamp,
                bytes: packet.bytes.clone(),
            };
            check_red(down.decode(packet)?.unwrap(), timestamp);
            assert!(down.decode(duplicate)?.is_none());
            assert!(up.encode(red_i420(Duration::ZERO))?.is_none());
        }
        Ok(())
    }

    #[test]
    fn mjpeg_roundtrip_and_dimension_check() -> MediaResult<()> {
        let mut bytes = Vec::new();
        jpeg_encoder::Encoder::new(&mut bytes, 90).encode(
            &[255, 0, 0].repeat(160 * 120),
            160,
            120,
            jpeg_encoder::ColorType::Rgb,
        )?;
        let timestamp = Duration::from_micros(12_345);
        let frame = VideoFrame { timestamp, bytes };
        let format = VideoFormat {
            pixel_format: PixelFormat::Mjpeg,
            ..FORMAT
        };
        let mut wrong = Uplink::new(VideoFormat {
            width: 320,
            ..format
        })?;
        assert!(wrong.encode(frame.clone()).is_err());
        let packet = Uplink::new(format)?.encode(frame)?.unwrap();
        check_red(Downlink::new()?.decode(packet)?.unwrap(), timestamp);
        Ok(())
    }

    #[test]
    fn capture_reads_once_and_checks_format_before_reading() -> MediaResult<()> {
        struct Probe {
            format: VideoFormat,
            reads: usize,
        }
        impl Camera for Probe {
            fn format(&self) -> VideoFormat {
                self.format
            }
            fn read(&mut self, timeout: Duration) -> MediaResult<Option<VideoFrame>> {
                assert_eq!(timeout, Duration::ZERO);
                self.reads += 1;
                Ok((self.reads == 2).then(|| red_i420(Duration::ZERO)))
            }
        }
        let mut camera = Probe {
            format: FORMAT,
            reads: 0,
        };
        let mut up = Uplink::new(FORMAT)?;
        assert!(up.capture(&mut camera, Duration::ZERO)?.is_none());
        assert!(up.capture(&mut camera, Duration::ZERO)?.is_some());
        camera.format.width = 320;
        assert!(up.capture(&mut camera, Duration::ZERO).is_err());
        assert_eq!(camera.reads, 2);
        Ok(())
    }

    #[test]
    fn invalid_formats_lengths_and_timestamps() -> MediaResult<()> {
        for format in [
            VideoFormat {
                width: 159,
                ..FORMAT
            },
            VideoFormat {
                height: u32::MAX - 1,
                ..FORMAT
            },
            VideoFormat {
                frame_rate_den: 0,
                ..FORMAT
            },
            VideoFormat {
                pixel_format: PixelFormat::Nv12,
                ..FORMAT
            },
        ] {
            assert!(Uplink::new(format).is_err());
        }
        let mut up = Uplink::new(FORMAT)?;
        let mut frame = red_i420(Duration::ZERO);
        frame.bytes.pop();
        assert!(up.encode(frame).is_err());
        assert!(up.encode(red_i420(Duration::MAX)).is_err());
        let mut down = Downlink::new()?;
        for bytes in [vec![], vec![1, 2, 3], vec![0; MAX_BYTES + 1]] {
            assert!(
                down.decode(Packet {
                    timestamp: Duration::ZERO,
                    bytes
                })
                .is_err()
            );
        }
        Ok(())
    }
}
