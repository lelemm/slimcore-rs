//! Android media provider. Package the accompanying Kotlin classes with the host app.
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::AndroidBackend;
#[cfg(all(target_os = "android", feature = "smoke"))]
mod smoke;

#[cfg(any(target_os = "android", test))]
mod formats {
    use slimcore_core::media::*;

    pub fn audio(format: AudioFormat) -> MediaResult<(i32, i32)> {
        if !matches!(format.channels, 1 | 2) || !(4000..=192000).contains(&format.sample_rate) {
            return Err("expected mono/stereo PCM16 at 4000..192000 Hz".into());
        }
        Ok((format.sample_rate as i32, format.channels.into()))
    }

    pub fn video(format: VideoFormat) -> MediaResult<(i32, i32, i32)> {
        let VideoFormat {
            width,
            height,
            frame_rate_num: num,
            frame_rate_den: den,
            pixel_format,
        } = format;
        if pixel_format != PixelFormat::I420
            || width == 0
            || height == 0
            || width % 2 != 0
            || height % 2 != 0
            || u64::from(width) * u64::from(height) > i32::MAX as u64 / 3
            || den == 0
            || num == 0
            || num % den != 0
        {
            return Err("expected even I420 dimensions and integral fps".into());
        }
        Ok((width as i32, height as i32, (num / den).try_into()?))
    }

    #[test]
    fn formats_require_complete_frames() {
        let f = VideoFormat {
            width: 640,
            height: 480,
            frame_rate_num: 60000,
            frame_rate_den: 2000,
            pixel_format: PixelFormat::I420,
        };
        assert_eq!(video(f).unwrap(), (640, 480, 30));
        assert!(
            video(VideoFormat {
                frame_rate_den: 0,
                ..f
            })
            .is_err()
        );
        assert!(
            video(VideoFormat {
                frame_rate_den: 2002,
                ..f
            })
            .is_err()
        );
        assert!(video(VideoFormat { width: 639, ..f }).is_err());
        assert!(
            video(VideoFormat {
                pixel_format: PixelFormat::Nv12,
                ..f
            })
            .is_err()
        );
        assert!(
            audio(AudioFormat {
                sample_rate: 48000,
                channels: 0
            })
            .is_err()
        );
    }
}
