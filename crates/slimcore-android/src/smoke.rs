use crate::AndroidBackend;
use jni::{JNIEnv, objects::JObject, sys::jstring};
use slimcore_core::media::*;
use slimcore_core::voice::{Downlink, FRAME, Uplink};
use std::time::Duration;

fn probe(env: &JNIEnv, host: &JObject) -> MediaResult<String> {
    let backend = AndroidBackend::new(env, host)?;
    let devices = backend.devices()?;
    let audio = AudioFormat {
        sample_rate: 48000,
        channels: 1,
    };
    let video = VideoFormat {
        width: 640,
        height: 480,
        frame_rate_num: 30,
        frame_rate_den: 1,
        pixel_format: PixelFormat::I420,
    };
    let camera = devices
        .iter()
        .find(|d| d.kind == DeviceKind::Camera)
        .ok_or("missing camera")?;
    let mic = devices
        .iter()
        .find(|d| d.kind == DeviceKind::Microphone)
        .ok_or("missing microphone")?;
    if mic.access != Access::Available || camera.access != Access::Available {
        if mic.access == Access::Available
            || camera.access == Access::Available
            || backend.open_microphone(None, audio).is_ok()
            || backend.open_camera(None, video).is_ok()
        {
            return Err("expected both permissions missing".into());
        }
        return Ok(format!(
            "PASS blocked mic={:?} camera={:?}",
            mic.access, camera.access
        ));
    }
    let mut speaker = backend.open_speaker(None, audio)?;
    let mut input = backend.open_microphone(None, audio)?;
    let timeout = Duration::from_secs(4);
    let mut samples = 0;
    let mut uplink = Uplink::new()?;
    let mut silent_peer = Uplink::new()?;
    let mut downlink = Downlink::new()?;
    let mut encoded = 0;
    for _ in 0..10 {
        for _ in 0..2 {
            silent_peer.encode(&[0; FRAME], |packet| downlink.push(packet))?;
            downlink.play(&mut *speaker)?;
        }
        let count = uplink.capture(&mut *input, timeout, |_| {
            encoded += 1;
            Ok(())
        })?;
        if count == 0 {
            return Err("mic timeout".into());
        }
        samples += count;
    }
    if encoded == 0 || encoded != samples / FRAME || downlink.stats().played != 17 {
        return Err("unexpected Opus packet count".into());
    }
    let mut stream = backend.open_camera(Some(&camera.id), video)?;
    let a = stream.read(timeout)?.ok_or("camera timeout")?;
    let b = stream.read(timeout)?.ok_or("camera timeout")?;
    if a.bytes.len() != 460800 || b.bytes.len() != 460800 || b.timestamp <= a.timestamp {
        return Err("invalid camera frames".into());
    }
    let dt = b.timestamp - a.timestamp;
    let mut encoder = slimcore_core::video::Uplink::new(video)?;
    let mut decoder = slimcore_core::video::Downlink::new()?;
    let mut rendered = 0;
    for frame in [a, b] {
        let timestamp = frame.timestamp;
        if let Some(packet) = encoder.encode(frame)? {
            let image = decoder.decode(packet)?.ok_or("no decoded picture")?;
            if (image.width, image.height) != (video.width, video.height)
                || image.timestamp != timestamp
                || image.rgba.len() != 640 * 480 * 4
            {
                return Err("invalid decoded picture".into());
            }
            rendered += 1;
        }
    }
    if rendered == 0 {
        return Err("all camera frames skipped".into());
    }
    Ok(format!(
        "PASS devices={} output=9600 input={samples} camera=2x460800 dt={dt:?} h264_rgba={rendered}",
        devices.len()
    ))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_slimcore_smoke_MainActivity_probe(
    env: JNIEnv,
    _activity: JObject,
    host: JObject,
) -> jstring {
    let result = probe(&env, &host).unwrap_or_else(|e| format!("FAIL {e}"));
    env.new_string(result)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
