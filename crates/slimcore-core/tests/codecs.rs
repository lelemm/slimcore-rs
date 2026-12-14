use slimcore_core::codecs::{CodecError::*, Offer, select_audio, select_video};

const AUDIO: Offer<'static> = Offer {
    payload_type: 119,
    encoding: "Opus",
    clock_rate: 48_000,
    channels: 2,
    fmtp: "minptime=10; useinbandfec=1; stereo=0",
    ptime_ms: Some(10),
};
const VIDEO: Offer<'static> = Offer {
    payload_type: 127,
    encoding: "h264",
    clock_rate: 90_000,
    channels: 1,
    fmtp: "PROFILE-LEVEL-ID=42E01F;packetization-mode=1;level-asymmetry-allowed=1",
    ptime_ms: None,
};
const LOCAL: [u8; 3] = [0x42, 0xc0, 0x1e];

#[test]
fn preserves_first_compatible_dynamic_mapping() {
    let offers = [
        Offer {
            encoding: "PCMU",
            payload_type: 0,
            ..AUDIO
        },
        Offer {
            payload_type: 95,
            ..AUDIO
        },
        Offer {
            payload_type: 96,
            fmtp: "",
            ptime_ms: None,
            ..AUDIO
        },
        AUDIO,
    ];
    assert_eq!(select_audio(&offers), Ok(96));
    assert_eq!(select_audio(&[AUDIO]), Ok(119));
    assert_eq!(select_audio(&[VIDEO]), Err(NoCommonCodec));
    assert_eq!(select_video(&[], LOCAL), Err(NoCommonCodec));
}

#[test]
fn validates_entire_stream_before_selection() {
    let alias = Offer {
        encoding: "red",
        ..AUDIO
    };
    assert_eq!(
        select_audio(&[AUDIO, alias]),
        Err(DuplicatePayloadType(119))
    );
    let invalid = Offer {
        payload_type: 128,
        ..VIDEO
    };
    assert_eq!(
        select_video(&[VIDEO, invalid], LOCAL),
        Err(InvalidPayloadType(128))
    );
}

#[test]
fn opus_requires_compatible_mapping_and_timing() {
    for offer in [
        Offer {
            channels: 1,
            ..AUDIO
        },
        Offer {
            clock_rate: 24_000,
            ..AUDIO
        },
        Offer {
            ptime_ms: Some(20),
            ..AUDIO
        },
    ] {
        assert_eq!(select_audio(&[offer]), Err(NoCommonCodec));
    }
    for fmtp in [
        "minptime=20",
        "maxptime=5",
        "stereo=1",
        "sprop-stereo=1",
        "stereo=0; STEREO=1",
        "stereo=0\r\n",
        "minptime=+1",
        "x=1",
        "usedtx",
    ] {
        assert_eq!(
            select_audio(&[Offer { fmtp, ..AUDIO }]),
            Err(NoCommonCodec),
            "{fmtp}"
        );
    }
}

#[test]
fn h264_skips_incompatible_profiles_and_requires_non_interleaved_mode() {
    for fmtp in [
        "profile-level-id=42e01f",
        "packetization-mode=0;profile-level-id=42e01f",
        "packetization-mode=2;profile-level-id=42e01f",
        "packetization-mode=1",
        "packetization-mode=1;profile-level-id=64001f",
        "packetization-mode=1;profile-level-id=42001f",
        "packetization-mode=1;profile-level-id=42e015;level-asymmetry-allowed=1",
        "packetization-mode=1;profile-level-id=42e1ff",
        "packetization-mode=1;profile-level-id=42e0ff",
        "packetization-mode=1;profile-level-id=42e0",
        "packetization-mode=1;profile-level-id=42e0zz",
        "packetization-mode=1;profile-level-id=42e01f;packetization-mode=1",
    ] {
        let bad = Offer {
            payload_type: 110,
            fmtp,
            ..VIDEO
        };
        assert_eq!(select_video(&[bad, VIDEO], LOCAL), Ok(127), "{fmtp}");
    }
    assert_eq!(
        select_video(&[VIDEO], [0x64, 0, 31]),
        Err(InvalidLocalProfile)
    );
    assert_eq!(
        select_video(
            &[Offer {
                clock_rate: 48_000,
                ..VIDEO
            }],
            LOCAL
        ),
        Err(NoCommonCodec)
    );
}

#[cfg(feature = "video")]
#[test]
fn matches_baseline_sps_produced_by_local_uplink() -> slimcore_core::media::MediaResult<()> {
    use slimcore_core::{
        media::{PixelFormat, VideoFormat, VideoFrame},
        video::Uplink,
    };
    let mut encoder = Uplink::new(VideoFormat {
        width: 320,
        height: 240,
        frame_rate_num: 25,
        frame_rate_den: 1,
        pixel_format: PixelFormat::I420,
    })?;
    let frame = encoder
        .encode(VideoFrame {
            timestamp: std::time::Duration::ZERO,
            bytes: vec![128; 320 * 240 * 3 / 2],
        })?
        .ok_or("missing initial frame")?;
    let sps = openh264::nal_units(&frame.bytes)
        .find(|nal| nal.get(3).is_some_and(|h| h & 31 == 7))
        .ok_or("missing SPS")?;
    let local = sps[4..7].try_into()?;
    assert_eq!(select_video(&[VIDEO], local), Ok(127));
    Ok(())
}

#[cfg(feature = "voice")]
#[test]
fn opus_transport_writes_offered_pt() -> slimcore_core::media::MediaResult<()> {
    use slimcore_core::{
        media::MediaResult,
        voice::{
            self,
            network::{PacketProtection, RtpConfig, RtpTransport},
        },
    };

    // Inspect only the header at the protection boundary.
    struct HeaderProbe;
    impl PacketProtection for HeaderProbe {
        fn protect(&mut self, buffer: &mut [u8], len: usize) -> MediaResult<usize> {
            assert_eq!(buffer[1] & 127, 119);
            buffer[..len].fill(0);
            Ok(len)
        }
        fn unprotect(&mut self, _: &mut [u8], _: usize) -> MediaResult<usize> {
            unreachable!()
        }
    }
    let config = RtpConfig {
        payload_type: select_audio(&[AUDIO])?,
        local_ssrc: 1,
        remote_ssrc: 2,
        sequence: 3,
        timestamp: 4,
    };
    let mut transport = RtpTransport::new(config, HeaderProbe)?;
    let mut packets = 0;
    voice::Uplink::new()?.encode(&[0; voice::FRAME], |packet| {
        transport.send(packet)?;
        packets += 1;
        Ok(())
    })?;
    assert_eq!(packets, 1);
    Ok(())
}

#[test]
fn opus_minimum_duration_does_not_imply_ten_ms_packets() {
    // RtmMediaManager example at file offsets 18e5f2 through 18e7af.
    // This checks the port's restrictions, not a service negotiation.
    let example = Offer {
        payload_type: 102,
        encoding: "opus",
        fmtp: "useinbandfec=1; minptime=10",
        ptime_ms: Some(20),
        ..AUDIO
    };
    use slimcore_core::codecs::{PacketTime, select_audio_for};
    assert_eq!(select_audio(&[example]), Err(NoCommonCodec));
    assert_eq!(select_audio_for(&[example], PacketTime::Ms20), Ok(102));
    assert_eq!(
        select_audio_for(
            &[Offer {
                fmtp: "maxptime=10",
                ..example
            }],
            PacketTime::Ms20
        ),
        Err(NoCommonCodec)
    );
    let local = Offer {
        ptime_ms: Some(10),
        ..example
    };
    assert_eq!(select_audio(&[local]), Ok(102));
}
