use crate::{CAMERA, MIC, SPEAKER};
use pipewire::spa::{
    param::{
        ParamType,
        audio::{AudioFormat, AudioInfoRaw},
        format::{FormatProperties as F, MediaSubtype, MediaType},
        format_utils::parse_format,
    },
    pod::{ChoiceValue, Object, Pod, Property, Value, property, serialize::PodSerializer},
    sys,
    utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes},
};
use slimcore_core::media::{DeviceKind, MediaResult};
use std::io::Cursor;

pub fn serialize(object: Object) -> MediaResult<Vec<u8>> {
    Ok(
        PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object))
            .map_err(|_| "SPA parameter serialization failed")?
            .0
            .into_inner(),
    )
}

pub fn offer(kind: DeviceKind) -> Object {
    let properties = if kind == DeviceKind::Camera {
        vec![
            property!(F::MediaType, Id, MediaType::Video),
            property!(F::MediaSubtype, Id, MediaSubtype::Mjpg),
            property!(
                F::VideoSize,
                Rectangle,
                Rectangle {
                    width: CAMERA.width,
                    height: CAMERA.height
                }
            ),
            property!(
                F::VideoFramerate,
                Fraction,
                Fraction {
                    num: CAMERA.frame_rate_num,
                    denom: CAMERA.frame_rate_den
                }
            ),
        ]
    } else {
        let mut info = AudioInfoRaw::new();
        info.set_format(AudioFormat::S16LE);
        info.set_rate(SPEAKER.sample_rate);
        let mut positions = [0; sys::SPA_AUDIO_MAX_CHANNELS as usize];
        if kind == DeviceKind::Speaker {
            info.set_channels(2);
            positions[..2].copy_from_slice(&[sys::SPA_AUDIO_CHANNEL_FL, sys::SPA_AUDIO_CHANNEL_FR]);
        } else {
            info.set_channels(1);
            positions[0] = sys::SPA_AUDIO_CHANNEL_MONO;
        }
        info.set_position(positions);
        info.into()
    };
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties,
    }
}

pub fn validate(kind: DeviceKind, pod: &Pod) -> MediaResult<()> {
    let media = parse_format(pod)?;
    if kind == DeviceKind::Camera && media == (MediaType::Video, MediaSubtype::Mjpg) {
        // libspa fixes camera choices as SPA_CHOICE_None. Its MJPEG parser
        // accepts both these wrapped values and directly encoded properties.
        let mut info = std::mem::MaybeUninit::<sys::spa_video_info_mjpg>::zeroed();
        // SAFETY: pod remains borrowed throughout the call, info is writable,
        // and spa_video_info_mjpg contains only integer fields.
        let info = unsafe {
            if sys::spa_format_video_mjpg_parse(pod.as_raw_ptr(), info.as_mut_ptr()) < 0 {
                return Err("invalid MJPEG format".into());
            }
            info.assume_init()
        };
        let size = info.size;
        let fps = info.framerate;
        if (size.width, size.height, fps.num, fps.denom)
            == (
                CAMERA.width,
                CAMERA.height,
                CAMERA.frame_rate_num,
                CAMERA.frame_rate_den,
            )
        {
            return Ok(());
        }
    } else if kind != DeviceKind::Camera && media == (MediaType::Audio, MediaSubtype::Raw) {
        let expected = if kind == DeviceKind::Speaker {
            SPEAKER
        } else {
            MIC
        };
        let mut info = AudioInfoRaw::new();
        info.parse(pod)?;
        if info.format() == AudioFormat::S16LE
            && info.rate() == expected.sample_rate
            && info.channels() == u32::from(expected.channels)
        {
            return Ok(());
        }
    }
    Err(format!("unexpected negotiated format for {kind:?}").into())
}

// The UVC source needs an explicit mappable allocation after SPA_PARAM_Format.
pub fn buffers() -> Object {
    let choice = |key, spec| {
        Property::new(
            key,
            Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), spec))),
        )
    };
    Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            choice(
                sys::SPA_PARAM_BUFFERS_buffers,
                ChoiceEnum::Range {
                    default: 8,
                    min: 2,
                    max: 16,
                },
            ),
            Property::new(sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
            choice(
                sys::SPA_PARAM_BUFFERS_size,
                ChoiceEnum::Range {
                    default: 1280 * 720 * 2,
                    min: 1,
                    max: i32::MAX,
                },
            ),
            Property::new(sys::SPA_PARAM_BUFFERS_stride, Value::Int(0)),
            choice(
                sys::SPA_PARAM_BUFFERS_dataType,
                ChoiceEnum::Flags {
                    default: 1 << sys::SPA_DATA_MemFd,
                    flags: vec![],
                },
            ),
        ],
    }
}

#[test]
fn formats_are_distinct() {
    use DeviceKind::*;
    for kind in [Speaker, Microphone, Camera] {
        let bytes = serialize(offer(kind)).unwrap();
        for target in [Speaker, Microphone, Camera] {
            assert_eq!(
                validate(target, Pod::from_bytes(&bytes).unwrap()).is_ok(),
                target == kind
            );
        }
    }
}
