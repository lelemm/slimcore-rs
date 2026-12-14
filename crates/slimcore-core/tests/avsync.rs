use slimcore_core::avsync::{
    Decision::{Drop, Hold, Present},
    SkewStats,
    Stream::{Audio, Video},
    SyncError, Timeline,
};
use std::time::Duration;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn different_arrivals_share_one_latency_budget() -> Result<(), SyncError> {
    let mut timeline = Timeline::new(ms(10_000), ms(500), ms(80), ms(15));
    timeline.anchor(Audio, 100, ms(10_000))?;
    timeline.anchor(Video, 900_000, ms(10_020))?;

    // Both frames were captured 40 ms after the sender origin.
    for (stream, rtp, delay) in [(Audio, 2020, 17), (Video, 901_800, 73)] {
        let arrival = ms(540 + delay);
        assert_eq!(timeline.deadline(stream, rtp)?, ms(620));
        assert_eq!(timeline.decide(stream, rtp, arrival)?, Hold(ms(80 - delay)));
        assert_eq!(timeline.decide(stream, rtp, ms(620))?, Present);
        assert_eq!(timeline.decide(stream, rtp, ms(635))?, Present);
        assert_eq!(
            timeline.decide(stream, rtp, ms(635) + Duration::from_nanos(1))?,
            Drop
        );
    }
    Ok(())
}

#[test]
fn opposite_drift_across_rollover_and_reordered_frames() -> Result<(), SyncError> {
    let mut timeline = Timeline::new(ms(0), ms(0), ms(60), ms(5));
    // +500 ppm audio, -200 ppm video. Both wrap before the second report.
    let a = u32::MAX - 30_000;
    let v = u32::MAX - 85_000;
    timeline.anchor(Audio, a, ms(0))?;
    timeline.anchor(Video, v, ms(0))?;
    let audio = |s: u32| a.wrapping_add(48_024 * s);
    let video = |s: u32| v.wrapping_add(89_982 * s);
    assert_eq!(timeline.observe_pair(audio(10), video(10))?, -7_000_000);
    timeline.anchor(Video, video(10), ms(10_000))?;
    timeline.anchor(Audio, audio(10), ms(10_000))?;
    for second in [11, 0, 4, 10, 3600] {
        assert_eq!(timeline.observe_pair(audio(second), video(second))?, 0);
        assert_eq!(
            timeline.deadline(Audio, audio(second))?,
            ms(u64::from(second) * 1000 + 60)
        );
    }
    Ok(())
}

#[test]
fn skew_counts_only_explicit_successful_pairs() -> Result<(), SyncError> {
    let mut timeline = Timeline::new(ms(0), ms(0), ms(0), ms(0));
    timeline.anchor(Video, 0, ms(0))?;
    assert_eq!(
        timeline.observe_pair(0, 0),
        Err(SyncError::MissingAnchor(Audio))
    );
    timeline.anchor(Audio, 0, ms(0))?;
    assert_eq!(timeline.observe_pair(0, 2700)?, 30_000_000);
    assert_eq!(timeline.observe_pair(480, 0)?, -10_000_000);
    assert_eq!(
        timeline.stats(),
        SkewStats {
            samples: 2,
            last_ns: -10_000_000,
            max_abs_ns: 30_000_000
        }
    );
    Ok(())
}

#[test]
fn rejected_reports_preserve_the_previous_clock() -> Result<(), SyncError> {
    let mut timeline = Timeline::new(ms(0), ms(0), ms(0), ms(0));
    timeline.anchor(Audio, 48_000, ms(1000))?;
    for (rtp, time) in [(0, 2000), (96_000, 1000), (96_000, 900), (150_000, 2000)] {
        assert_eq!(
            timeline.anchor(Audio, rtp, ms(time)),
            Err(SyncError::InvalidAnchor)
        );
    }
    let ambiguous = 48_000 + (1 << 31);
    assert_eq!(
        timeline.anchor(Audio, ambiguous, ms(2000)),
        Err(SyncError::AmbiguousTimestamp)
    );
    assert_eq!(
        timeline.deadline(Audio, ambiguous),
        Err(SyncError::AmbiguousTimestamp)
    );
    assert_eq!(timeline.deadline(Audio, 96_000)?, ms(2000));
    Ok(())
}

#[test]
fn local_time_range_is_checked_after_applying_the_offset() -> Result<(), SyncError> {
    let mut timeline = Timeline::new(Duration::MAX, ms(0), ms(0), ms(0));
    timeline.anchor(Audio, 1, Duration::MAX)?;
    assert_eq!(timeline.deadline(Audio, 0), Err(SyncError::OutOfRange));
    assert_eq!(timeline.deadline(Audio, 1)?, ms(0));
    let mut timeline = Timeline::new(ms(0), Duration::MAX, ms(0), ms(0));
    timeline.anchor(Video, 0, ms(0))?;
    assert_eq!(timeline.deadline(Video, 0)?, Duration::MAX);
    assert_eq!(timeline.deadline(Video, 1), Err(SyncError::OutOfRange));
    Ok(())
}
