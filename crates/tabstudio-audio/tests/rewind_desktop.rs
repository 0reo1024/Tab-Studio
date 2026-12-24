use std::time::{SystemTime, UNIX_EPOCH};
use tabstudio_audio::recorder::{backing_path, read_wav, Recorder, RecorderConfig};
use tabstudio_audio::live::{live_parts, LiveStatus};
use std::sync::atomic::Ordering::Relaxed;

#[test]
fn zero_volume_keeps_raw_desktop_audio_separate_from_score() {
    let status = LiveStatus::new();
    status.recording.store(true, Relaxed);
    status.record_score.store(true, Relaxed);
    status.record_desktop.store(true, Relaxed);
    status.desktop_gain.store(0f32.to_bits(), Relaxed);
    let mut parts = live_parts(status, 64, 128, 1);
    for i in 0..128 {
        parts.desktop.push(i as f32 / 256.0).unwrap();
        parts.desktop.push(-0.25).unwrap();
    }
    parts.tap.push(&[0.125; 128], 1);
    parts.stage.process(&mut [0.25; 128], &mut [0.5; 128], 128, false);
    for i in 0..128 {
        assert_eq!(parts.back.pop().unwrap(), 0.25);
        assert_eq!(parts.back.pop().unwrap(), 0.5);
        assert_eq!(parts.desktop_record.pop().unwrap(), i as f32 / 256.0);
        assert_eq!(parts.desktop_record.pop().unwrap(), -0.25);
    }
}

#[test]
fn desktop_can_arrive_before_its_dry_frames() {
    let id = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("tab-desktop-first-{id}"));
    let recorder = Recorder::new(RecorderConfig {
        dir: dir.clone(), takes: dir.join("takes"), rate: 100, channels: 1,
        history_seconds: 2, segment_seconds: 3, disk_cap: 1 << 20,
    });
    recorder.feed_with_sources(&[0.0; 20], &[], &[], &[0.0; 80], &[0.25; 80], None);
    recorder.feed(&[0.0; 20], &[], None);
    assert_eq!(recorder.snapshot(0, 40).desktop, vec![0.25; 80]);
    assert_eq!(recorder.last_error(), None);
    drop(recorder);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rewind_remixes_the_same_range_without_changing_score_or_di() {
    let id = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("tab-rewind-{id}"));
    let recorder = Recorder::new(RecorderConfig {
        dir: dir.clone(), takes: dir.join("takes"), rate: 100, channels: 1,
        history_seconds: 1, segment_seconds: 3, disk_cap: 1 << 20,
    });
    recorder.set_desktop_gain(0.0);
    let score = [0.125, -0.125].repeat(60);
    let desktop = [0.25, 0.125].repeat(60);
    for _ in 0..2 {
        recorder.feed_with_sources(&[0.0625; 60], &[], &[0.0; 60], &score, &desktop, None);
    }
    // The selection spans the circular buffer boundary.
    let snapshot = recorder.snapshot(80, 120);
    assert_eq!(snapshot.desktop, desktop[..80]);
    assert_eq!(snapshot.back, score[..80]);
    for gain in [0.0, 0.5, 2.0, 1.0] {
        recorder.set_desktop_gain(gain);
        let save = recorder.prepare_save(80, 120, "{}").unwrap();
        recorder.set_desktop_gain(0.0);
        let path = save().unwrap();
        assert_eq!(read_wav(&path).unwrap(), vec![0.0625; 40]);
        let backing = read_wav(&backing_path(&path)).unwrap();
        assert_eq!(backing, [0.125 + gain * 0.25, -0.125 + gain * 0.125].repeat(40));
    }
    drop(recorder);
    std::fs::remove_dir_all(dir).unwrap();
}
