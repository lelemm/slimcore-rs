#![cfg(feature = "viewer")]

use slimcore_core::{
    viewer::DisplayFrame,
    viewer::{Presentation, Viewer},
};
use std::{
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

fn frame(ms: u64) -> DisplayFrame {
    DisplayFrame {
        timestamp: Duration::from_millis(ms),
        width: 16,
        height: 32,
        rgba: vec![ms as u8; 16 * 32 * 4],
    }
}

#[test]
fn stalled_renderer_gets_one_wake_and_the_latest_allocation() {
    let (tx, rx) = mpsc::channel();
    let mut viewer = Viewer::new(Arc::new(move || tx.send(()).unwrap()));
    let sink = viewer.start(0).unwrap();
    let before = Instant::now();
    let (sink, ptr) = thread::spawn(move || {
        for ms in 0..100 {
            assert!(sink.publish(frame(ms)));
        }
        let mut last = frame(100);
        last.width = 32;
        last.height = 16;
        let ptr = last.rgba.as_ptr() as usize;
        assert!(sink.publish(last));
        (sink, ptr)
    })
    .join()
    .unwrap();
    assert_eq!(rx.try_iter().count(), 1);
    let Some((0, time, Presentation::Frame(image))) = viewer.take_timed() else {
        panic!("expected latest frame")
    };
    assert!((before..=Instant::now()).contains(&time));
    assert_eq!(image.timestamp, Duration::from_millis(100));
    assert_eq!((image.width, image.height), (32, 16));
    assert_eq!(image.rgba, frame(100).rgba);
    assert_eq!(image.rgba.as_ptr() as usize, ptr);
    assert!(viewer.take().is_none());
    assert!(!sink.publish(frame(100)));
    assert!(!sink.publish(frame(99)));
    assert!(rx.try_recv().is_err());
    assert!(sink.publish(frame(101)));
    assert_eq!(rx.try_iter().count(), 1);
    drop(sink);
    assert!(matches!(viewer.take(), Some(Presentation::Clear)));
    assert!(rx.try_recv().is_err());
}

#[test]
fn replacement_rejects_late_frames_stops_and_drops() {
    let mut viewer = Viewer::new(Arc::new(|| {}));
    let old = viewer.start(10).unwrap();
    assert!(old.publish(frame(40)));
    let current = viewer.start(11).unwrap();
    assert!(matches!(
        viewer.take_timed(),
        Some((11, _, Presentation::Clear))
    ));
    assert!(current.publish(frame(0)));
    assert!(viewer.start(10).is_none());
    assert!(viewer.start(11).is_none());
    assert!(!old.publish(frame(50)));
    assert!(!viewer.stop(10));
    drop(old);
    assert!(matches!(viewer.take(), Some(Presentation::Frame(_))));
    assert!(viewer.stop(11));
    assert!(!current.publish(frame(1)));
    assert!(!viewer.stop(11));
    assert!(viewer.start(11).is_none());
    let next = viewer.start(12).unwrap();
    assert!(matches!(
        viewer.take_timed(),
        Some((12, _, Presentation::Clear))
    ));
    assert!(next.publish(frame(0)));
    drop(viewer);
    assert!(!next.publish(frame(1)));
}

#[test]
fn worker_exit_wakes_the_renderer_to_release_its_texture() {
    let (tx, rx) = mpsc::channel();
    let mut viewer = Viewer::new(Arc::new(move || tx.send(()).unwrap()));
    let sink = viewer.start(1).unwrap();
    assert!(sink.publish(frame(0)));
    assert!(rx.try_recv().is_ok());
    assert!(matches!(viewer.take(), Some(Presentation::Frame(_))));
    thread::spawn(move || drop(sink)).join().unwrap();
    assert!(rx.try_recv().is_ok());
    assert!(matches!(viewer.take(), Some(Presentation::Clear)));
    assert!(viewer.take().is_none());
    assert!(!viewer.stop(1));
}

#[test]
fn spare_is_bounded_and_private_to_its_generation() {
    let mut viewer = Viewer::new(Arc::new(|| {}));
    let sink = viewer.start(1).unwrap();
    assert!(sink.publish(frame(1)));
    assert!(sink.publish(frame(2)));
    let spare = sink.take_buffer();
    assert!(spare.is_empty());
    assert_eq!(spare.capacity(), 16 * 32 * 4);
    assert_eq!(sink.take_buffer().capacity(), 0);
    let Some(Presentation::Frame(image)) = viewer.take() else {
        panic!()
    };
    let ptr = image.rgba.as_ptr();
    viewer.recycle(1, image.rgba);
    let returned = sink.take_buffer();
    assert!(returned.is_empty());
    assert_eq!(returned.as_ptr(), ptr);
    viewer.recycle(1, returned);
    let next = viewer.start(2).unwrap();
    viewer.recycle(1, spare);
    assert_eq!(next.take_buffer().capacity(), 0);
    viewer.recycle(2, frame(3).rgba);
    assert_eq!(sink.take_buffer().capacity(), 0);
    assert_ne!(next.take_buffer().capacity(), 0);
}

#[test]
fn malformed_or_oversized_frames_leave_the_slot_intact() {
    let mut viewer = Viewer::new(Arc::new(|| {}));
    let sink = viewer.start(1).unwrap();
    assert!(sink.publish(frame(1)));
    for (width, height) in [
        (0, 32),
        (8, 64),
        (64, 8),
        (32, 32),
        (1081, 1081),
        (u32::MAX, u32::MAX),
    ] {
        assert!(!sink.publish(DisplayFrame {
            width,
            height,
            ..frame(2)
        }));
    }
    let mut image = frame(2);
    image.rgba.reserve_exact(1920 * 1080 * 4);
    assert!(!sink.publish(image));
    let Some(Presentation::Frame(image)) = viewer.take() else {
        panic!()
    };
    assert_eq!(image.timestamp, Duration::from_millis(1));
    assert!(sink.publish(frame(2)));
}

#[test]
#[cfg(feature = "video")]
fn decoded_portrait_reaches_the_surface_as_opaque_rgba() -> slimcore_core::media::MediaResult<()> {
    use slimcore_core::{
        media::{PixelFormat, VideoFormat, VideoFrame},
        video::{Downlink, Uplink},
    };

    let mut encoder = Uplink::new(VideoFormat {
        width: 120,
        height: 160,
        frame_rate_num: 30,
        frame_rate_den: 1,
        pixel_format: PixelFormat::I420,
    })?;
    let timestamp = Duration::from_millis(40);
    let pixels = 120 * 160;
    let mut bytes = vec![81; pixels];
    bytes.resize(pixels * 5 / 4, 90);
    bytes.resize(pixels * 3 / 2, 240);
    let packet = encoder.encode(VideoFrame { timestamp, bytes })?.unwrap();
    let mut viewer = Viewer::new(Arc::new(|| {}));
    let sink = viewer.start(7).unwrap();
    assert!(sink.publish(Downlink::new()?.decode(packet)?.unwrap()));
    let Some(Presentation::Frame(image)) = viewer.take() else {
        panic!("expected decoded portrait")
    };
    assert_eq!(image.timestamp, timestamp);
    assert_eq!((image.width, image.height), (120, 160));
    assert!(
        image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] > 190 && p[1] < 40 && p[2] < 40 && p[3] == 255)
    );
    Ok(())
}
