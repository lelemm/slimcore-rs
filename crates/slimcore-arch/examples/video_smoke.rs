//! Local camera loopback. No frame bytes leave the process.
#[cfg(target_os = "linux")]
fn main() -> slimcore_core::media::MediaResult<()> {
    use slimcore_arch::{CAMERA, PipeWireBackend};
    use slimcore_core::{
        media::MediaBackend,
        video::{Downlink, Uplink},
    };
    use std::time::{Duration, Instant};

    let mut camera = PipeWireBackend.open_camera(None, CAMERA)?;
    let mut uplink = Uplink::new(camera.format())?;
    let mut downlink = Downlink::new()?;
    let mut previous = None;
    let mut displayed = 0;
    let start = Instant::now();
    while displayed < 30 && start.elapsed() < Duration::from_secs(6) {
        let Some(packet) = uplink.capture(&mut *camera, Duration::from_millis(250))? else {
            continue;
        };
        let timestamp = packet.timestamp;
        let image = downlink.decode(packet)?.ok_or("missing picture")?;
        if (image.width, image.height) != (CAMERA.width, CAMERA.height)
            || image.rgba.len() != (CAMERA.width * CAMERA.height * 4) as usize
            || image.timestamp != timestamp
            || previous.is_some_and(|last| timestamp <= last)
        {
            return Err("invalid decoded picture or timestamp".into());
        }
        previous = Some(timestamp);
        displayed += 1;
    }
    println!(
        "{displayed} MJPEG -> H.264 -> RGBA frames in {:?}",
        start.elapsed()
    );
    if displayed < 30 {
        return Err("insufficient video frames".into());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("requires Linux PipeWire");
}
