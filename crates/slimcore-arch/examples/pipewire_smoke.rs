#[cfg(target_os = "linux")]
fn main() -> slimcore_core::media::MediaResult<()> {
    use slimcore_arch::{CAMERA, MIC, PipeWireBackend, SPEAKER};
    use slimcore_core::media::{DeviceKind, MediaBackend};
    use std::time::{Duration, Instant};

    let backend = PipeWireBackend;
    let devices = backend.devices()?;
    for kind in [
        DeviceKind::Speaker,
        DeviceKind::Microphone,
        DeviceKind::Camera,
    ] {
        devices
            .iter()
            .find(|d| d.kind == kind && d.is_default)
            .ok_or_else(|| format!("missing default {kind:?}"))?;
        println!("{kind:?} default found");
    }
    let mut speaker = backend.open_speaker(None, SPEAKER)?;
    let mut mic = backend.open_microphone(None, MIC)?;
    let mut camera = backend.open_camera(None, CAMERA)?;
    println!(
        "Negotiated {:?} {:?} {:?}",
        speaker.format(),
        mic.format(),
        camera.format()
    );
    while mic.read(Duration::ZERO)?.is_some() {}
    let mut samples = 0;
    let mut frames = 0;
    let mut previous = None;
    let start = Instant::now();
    for _ in 0..210 {
        speaker.write(&[0; 960])?;
        while let Some(pcm) = mic.read(Duration::ZERO)? {
            samples += pcm.len();
        }
        while let Some(frame) = camera.read(Duration::ZERO)? {
            if previous.is_some_and(|t| frame.timestamp <= t) {
                return Err("non-monotonic timestamp".into());
            }
            previous = Some(frame.timestamp);
            frames += 1;
        }
    }
    println!(
        "Concurrent {:?}: queued 100800 silent stereo frames, discarded {samples} mono samples and {frames} MJPEG frames",
        start.elapsed()
    );
    if samples < 72000 || frames < 24 {
        return Err("insufficient concurrent capture".into());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("requires Linux PipeWire");
}
