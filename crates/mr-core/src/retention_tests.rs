use super::*;

fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-12-04T12:00:00+07:00").unwrap_or_default()
}
fn root() -> PathBuf {
    PathBuf::from("/data/meetings")
}
fn dir(name: &str) -> PathBuf {
    root().join(format!("2026-01-01_000000_{name}"))
}
fn rec(name: &str, days_ago: Option<i64>, has_audio: bool) -> MeetingRecord {
    MeetingRecord {
        dir: dir(name),
        started_at: now() - Duration::days(10_000),
        ended_at: days_ago.map(|d| now() - Duration::days(d)),
        has_audio,
        processed: true,
    }
}
fn plan(ms: &[MeetingRecord], p: &RetentionPolicy) -> Vec<PlannedDeletion> {
    plan_retention(&root(), ms, now(), None, p).unwrap_or_else(|e| panic!("{e}"))
}
fn audio(name: &str) -> PlannedDeletion {
    PlannedDeletion::Audio { dir: dir(name) }
}
fn meeting(name: &str) -> PlannedDeletion {
    PlannedDeletion::Meeting { dir: dir(name) }
}
fn both(audio: u32, meeting: u32) -> RetentionPolicy {
    RetentionPolicy {
        delete_audio_after_days: Some(audio),
        delete_meeting_after_days: Some(meeting),
        ..RetentionPolicy::default()
    }
}

#[test]
fn default_policy() {
    assert_eq!(
        RetentionPolicy::default(),
        RetentionPolicy {
            delete_audio_after_days: Some(30),
            delete_meeting_after_days: None,
            max_meeting_deletions_per_run: 5,
            max_clock_jump_days: 7,
        }
    );
}

#[test]
fn deletes_audio_at_or_after_threshold_only() {
    let ms = [
        rec("a", Some(29), true),
        rec("b", Some(30), true),
        rec("c", Some(400), true),
    ];
    assert_eq!(
        plan(&ms, &RetentionPolicy::default()),
        [audio("b"), audio("c")]
    );
}

#[test]
fn just_under_threshold_is_kept() {
    let mut m = rec("a", Some(30), true);
    m.ended_at = m.ended_at.map(|t| t + Duration::seconds(1));
    assert!(plan(&[m], &RetentionPolicy::default()).is_empty());
}

#[test]
fn meetings_without_audio_or_unprocessed_keep_audio_rules() {
    assert!(plan(&[rec("a", Some(90), false)], &RetentionPolicy::default()).is_empty());
    let mut m = rec("a", Some(90), true);
    m.processed = false;
    assert!(plan(&[m], &RetentionPolicy::default()).is_empty());
}

#[test]
fn whole_meeting_deletion_supersedes_audio() {
    let mut unprocessed = rec("d", Some(400), true);
    unprocessed.processed = false;
    let ms = [
        rec("a", Some(400), true),
        rec("b", Some(400), false),
        rec("c", Some(100), true),
        unprocessed,
    ];
    assert_eq!(
        plan(&ms, &both(30, 365)),
        [meeting("a"), meeting("b"), audio("c"), meeting("d")]
    );
}

#[test]
fn none_means_keep_forever_and_zero_means_now() {
    let keep = RetentionPolicy {
        delete_audio_after_days: None,
        ..RetentionPolicy::default()
    };
    assert!(plan(&[rec("a", Some(10_000), true)], &keep).is_empty());
    let zero = RetentionPolicy {
        delete_audio_after_days: Some(0),
        ..RetentionPolicy::default()
    };
    assert_eq!(plan(&[rec("a", Some(0), true)], &zero), [audio("a")]);
}

#[test]
fn ongoing_and_future_meetings_are_kept() {
    let ms = [rec("ongoing", None, true), rec("future", Some(-1), true)];
    assert!(plan(&ms, &both(0, 0)).is_empty());
}

#[test]
fn works_across_utc_offsets() {
    let mut m = rec("a", None, true);
    m.ended_at = DateTime::parse_from_rfc3339("2026-11-04T05:00:00+00:00").ok();
    // 2026-11-04T05:00Z == 2026-11-04T12:00+07:00 -> exactly 30 days
    assert_eq!(plan(&[m], &RetentionPolicy::default()).len(), 1);
}

#[test]
fn empty_input() {
    assert!(plan(&[], &RetentionPolicy::default()).is_empty());
}

#[test]
fn only_valid_meeting_dirs_directly_under_root_are_planned() {
    let mut bad = Vec::new();
    for d in [
        PathBuf::from("/"),
        root(),
        PathBuf::from("/data"),
        root().join("not-a-meeting"),
        root().join("2026-01-01_000000_a").join("nested"),
        root().join("..").join("2026-01-01_000000_a"),
        PathBuf::from("/elsewhere/2026-01-01_000000_a"),
        PathBuf::from("2026-01-01_000000_a"),
        root().join("2026-01-01_000000_a").join(".."),
    ] {
        let mut m = rec("x", Some(1_000), true);
        m.dir = d;
        bad.push(m);
    }
    assert!(plan(&bad, &both(0, 0)).is_empty());
}

#[test]
fn ended_before_started_is_skipped() {
    let mut m = rec("a", Some(400), true);
    m.started_at = now() - Duration::days(1);
    assert!(plan(&[m], &both(0, 0)).is_empty());
}

#[test]
fn whole_meeting_deletions_are_capped_per_run() {
    let ms: Vec<MeetingRecord> = (0..8)
        .map(|i| rec(&format!("m{i}"), Some(400), true))
        .collect();
    let out = plan(&ms, &both(30, 365));
    let meetings = out
        .iter()
        .filter(|d| matches!(d, PlannedDeletion::Meeting { .. }))
        .count();
    assert_eq!(meetings, 5);
    assert_eq!(
        out[..5],
        [
            meeting("m0"),
            meeting("m1"),
            meeting("m2"),
            meeting("m3"),
            meeting("m4")
        ]
    );
    // over-cap meetings still lose their audio this run
    assert_eq!(out[5..], [audio("m5"), audio("m6"), audio("m7")]);
}

#[test]
fn clock_anomalies_refuse_to_plan() {
    let ms = [rec("a", Some(400), true)];
    let p = RetentionPolicy::default();
    let backwards = plan_retention(&root(), &ms, now(), Some(now() + Duration::seconds(1)), &p);
    assert!(matches!(backwards, Err(CoreError::ClockAnomaly(_))));
    let jump = plan_retention(
        &root(),
        &ms,
        now(),
        Some(now() - Duration::days(7) - Duration::seconds(1)),
        &p,
    );
    assert!(matches!(jump, Err(CoreError::ClockAnomaly(_))));
    let ok = plan_retention(&root(), &ms, now(), Some(now() - Duration::days(7)), &p);
    assert_eq!(ok.map(|v| v.len()), Ok(1));
    let same = plan_retention(&root(), &ms, now(), Some(now()), &p);
    assert_eq!(same.map(|v| v.len()), Ok(1));
}
