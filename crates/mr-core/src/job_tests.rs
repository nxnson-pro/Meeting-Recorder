use super::*;

const MODELS: &[&str] = &["large-v3-turbo", "qwen2.5:7b"];

fn meta(status: JobStatus) -> MeetingMeta {
    MeetingMeta {
        schema_version: CURRENT_SCHEMA_VERSION,
        id: "2026-12-04_143000_sprint".into(),
        title: "Sprint – tuần 49".into(),
        started_at: DateTime::parse_from_rfc3339("2026-12-04T14:30:00+07:00").unwrap_or_default(),
        ended_at: DateTime::parse_from_rfc3339("2026-12-04T15:35:10+07:00").ok(),
        origin: RecordingOrigin::Auto,
        sync_offset_ms: -120,
        status,
        attempts: 1,
        whisper_model: Some("large-v3-turbo".into()),
        llm_model: None,
        meeting_type: Default::default(),
        speaker_names: Default::default(),
        source_app: None,
        fresh_transcript: false,
    }
}

#[test]
fn fresh_transcript_flag_defaults_off_and_is_written_only_when_set() {
    let m = meta(JobStatus::Recorded);
    let json = m.to_json().unwrap();
    assert!(!json.contains("fresh_transcript"), "{json}");
    assert!(!MeetingMeta::from_json(&json).unwrap().fresh_transcript);
    let rerun = MeetingMeta {
        fresh_transcript: true,
        ..m
    };
    let back = MeetingMeta::from_json(&rerun.to_json().unwrap()).unwrap();
    assert!(back.fresh_transcript);
}

#[test]
fn roundtrip_every_status() {
    for st in [
        JobStatus::Recording,
        JobStatus::Recorded,
        JobStatus::Transcribing {
            done_chunks: 3,
            total_chunks: 7,
        },
        JobStatus::Transcribing {
            done_chunks: 0,
            total_chunks: 0,
        },
        JobStatus::Transcribed,
        JobStatus::Summarizing,
        JobStatus::Done,
        JobStatus::Failed {
            stage: Stage::Summarizing,
            message: "Ollama không chạy".into(),
            retryable: true,
        },
    ] {
        let m = meta(st);
        let json = m.to_json().unwrap_or_default();
        assert_eq!(MeetingMeta::from_json(&json).ok(), Some(m));
    }
}

#[test]
fn json_shape_is_stable() {
    let json = meta(JobStatus::Transcribing {
        done_chunks: 1,
        total_chunks: 4,
    })
    .to_json()
    .unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    assert_eq!(
        v["status"],
        serde_json::json!({"state": "transcribing", "done_chunks": 1, "total_chunks": 4})
    );
    assert_eq!(v["schema_version"], 1);
    assert_eq!(v["attempts"], 1);
    assert_eq!(v["origin"], "auto");
    assert_eq!(v["started_at"], "2026-12-04T14:30:00+07:00");
}

#[test]
fn progress_fraction_handles_zero_and_overflow() {
    assert_eq!(progress_fraction(0, 0), 0.0);
    assert_eq!(progress_fraction(5, 0), 0.0);
    assert_eq!(progress_fraction(1, 4), 0.25);
    assert_eq!(progress_fraction(4, 4), 1.0);
    assert_eq!(progress_fraction(9, 4), 1.0);
}

#[test]
fn optional_fields_may_be_missing() {
    let json = r#"{"id":"x","title":"t","started_at":"2026-12-04T14:30:00+07:00","origin":"manual","status":{"state":"recorded"}}"#;
    let m = MeetingMeta::from_json(json).ok();
    assert!(m.as_ref().is_some_and(|m| m.ended_at.is_none()
        && m.sync_offset_ms == 0
        && m.llm_model.is_none()
        && m.schema_version == 0
        && m.attempts == 0));
}

#[test]
fn invalid_json_is_error() {
    assert!(MeetingMeta::from_json("{").is_err());
    assert!(MeetingMeta::from_json(r#"{"id":"x"}"#).is_err());
}

#[test]
fn oversized_json_is_rejected() {
    let big = format!("{{\"title\":\"{}\"}}", "a".repeat(MAX_META_BYTES));
    assert_eq!(
        MeetingMeta::from_json(&big),
        Err(CoreError::TooLarge {
            limit: MAX_META_BYTES
        })
    );
}

#[test]
fn validate_accepts_good_meta() {
    assert_eq!(meta(JobStatus::Done).validate(MODELS), Ok(()));
    let mut m = meta(JobStatus::Recording);
    m.ended_at = None;
    m.whisper_model = None;
    assert_eq!(m.validate(&[]), Ok(()));
}

#[test]
fn validate_rejects_bad_meta() {
    let check = |f: &dyn Fn(&mut MeetingMeta)| {
        let mut m = meta(JobStatus::Done);
        f(&mut m);
        assert!(
            matches!(m.validate(MODELS), Err(CoreError::InvalidMeta(_))),
            "{m:?}"
        );
    };
    check(&|m| m.id = "../../etc".into());
    check(&|m| m.id = "2026-12-04_1430_sprint".into());
    check(&|m| m.whisper_model = Some("evil; rm -rf".into()));
    check(&|m| m.llm_model = Some("unknown".into()));
    check(&|m| m.ended_at = DateTime::parse_from_rfc3339("2026-12-04T14:29:59+07:00").ok());
    check(&|m| m.schema_version = CURRENT_SCHEMA_VERSION + 1);
    check(&|m| {
        m.status = JobStatus::Transcribing {
            done_chunks: 5,
            total_chunks: 4,
        }
    });
}

#[test]
fn resume_rules() {
    use JobStatus::*;
    let r = |s: &JobStatus| next_stage_on_resume(s, 0);
    assert_eq!(r(&Recording), Some(Stage::FinalizeRecording));
    assert_eq!(r(&Recorded), Some(Stage::Transcribing));
    assert_eq!(
        r(&Transcribing {
            done_chunks: 9,
            total_chunks: 10
        }),
        Some(Stage::Transcribing)
    );
    assert_eq!(r(&Transcribed), Some(Stage::Summarizing));
    assert_eq!(r(&Summarizing), Some(Stage::Summarizing));
    assert_eq!(r(&Done), None);
    let f = |stage, retryable| Failed {
        stage,
        message: String::new(),
        retryable,
    };
    assert_eq!(r(&f(Stage::Summarizing, true)), Some(Stage::Summarizing));
    assert_eq!(r(&f(Stage::Transcribing, true)), Some(Stage::Transcribing));
    assert_eq!(
        r(&f(Stage::FinalizeRecording, true)),
        Some(Stage::FinalizeRecording)
    );
    assert_eq!(r(&f(Stage::Transcribing, false)), None);
}

#[test]
fn resume_stops_after_max_attempts() {
    let s = JobStatus::Summarizing;
    assert_eq!(
        next_stage_on_resume(&s, MAX_AUTO_RESUME_ATTEMPTS - 1),
        Some(Stage::Summarizing)
    );
    assert_eq!(next_stage_on_resume(&s, MAX_AUTO_RESUME_ATTEMPTS), None);
    assert_eq!(next_stage_on_resume(&JobStatus::Recording, u32::MAX), None);
}

#[test]
fn old_meta_gets_default_template_and_names_are_validated() {
    let mut m = meta(JobStatus::Done);
    let json = m
        .to_json()
        .unwrap()
        .replace("\"meeting_type\": \"general\",", "");
    assert_eq!(
        MeetingMeta::from_json(&json).unwrap().meeting_type,
        crate::template::MeetingType::General
    );
    m.speaker_names.me = "Sơn".into();
    assert!(m.validate(MODELS).is_ok());
    m.speaker_names.others = "A: [b]".into();
    assert!(m.validate(MODELS).is_err());
}
