//! Consent and robustness tests for the detection state machine, including
//! an exhaustive search over short event sequences.

use mr_core::clock::Millis;
use mr_core::detection::{
    Action, DetectionConfig, DetectionState, Detector, Event, RecordingOrigin, SignalSnapshot,
};

fn tick(teams_running: bool, teams_input_active: bool, at_ms: Millis) -> Event {
    Event::Tick(SignalSnapshot {
        teams_running,
        teams_input_active,
        own_input_active: false,
        at_ms,
    })
}

fn prompting() -> Detector {
    let mut d = Detector::new(DetectionConfig::default());
    d.handle(tick(true, true, 0));
    assert_eq!(
        d.handle(tick(true, true, 5_000)),
        vec![Action::ShowPrompt { prompt_id: 1 }]
    );
    d
}

#[test]
fn accept_with_wrong_prompt_id_is_ignored() {
    let mut d = prompting();
    assert!(d
        .handle(Event::UserAccepted {
            prompt_id: 7,
            at_ms: 6_000
        })
        .is_empty());
    assert!(d
        .handle(Event::UserDeclined {
            prompt_id: 7,
            at_ms: 6_000
        })
        .is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Prompting {
            since: 5_000,
            prompt_id: 1
        }
    );
}

#[test]
fn stale_accept_from_previous_prompt_does_not_start_recording() {
    let mut d = prompting();
    d.handle(Event::UserDeclined {
        prompt_id: 1,
        at_ms: 6_000,
    });
    d.handle(tick(false, false, 7_000)); // Teams quits -> Idle
    d.handle(tick(true, true, 100_000));
    assert_eq!(
        d.handle(tick(true, true, 105_000)),
        vec![Action::ShowPrompt { prompt_id: 2 }]
    );
    assert!(d
        .handle(Event::UserAccepted {
            prompt_id: 1,
            at_ms: 106_000
        })
        .is_empty());
    assert_eq!(
        d.handle(Event::UserAccepted {
            prompt_id: 2,
            at_ms: 106_000
        }),
        vec![
            Action::DismissPrompt,
            Action::StartRecording {
                origin: RecordingOrigin::Auto
            }
        ]
    );
}

#[test]
fn accept_timestamped_at_or_after_timeout_is_a_decline() {
    let mut d = prompting();
    // no tick arrived to time the prompt out, but the click itself is late
    assert_eq!(
        d.handle(Event::UserAccepted {
            prompt_id: 1,
            at_ms: 65_000
        }),
        vec![Action::DismissPrompt]
    );
    assert_eq!(d.state(), DetectionState::Declined { quiet_since: None });
    let mut d = prompting();
    assert_eq!(
        d.handle(Event::UserAccepted {
            prompt_id: 1,
            at_ms: 64_999
        }),
        vec![
            Action::DismissPrompt,
            Action::StartRecording {
                origin: RecordingOrigin::Auto
            }
        ]
    );
}

#[test]
fn recording_uses_event_timestamps() {
    let mut d = prompting();
    d.handle(Event::UserAccepted {
        prompt_id: 1,
        at_ms: 7_777,
    });
    assert_eq!(
        d.state(),
        DetectionState::Recording {
            origin: RecordingOrigin::Auto,
            since: 7_777
        }
    );
    let mut d = Detector::new(DetectionConfig::default());
    d.handle(Event::ManualStart { at_ms: 4_242 });
    assert_eq!(
        d.state(),
        DetectionState::Recording {
            origin: RecordingOrigin::Manual,
            since: 4_242
        }
    );
}

#[test]
fn recording_failed_during_call_does_not_reprompt() {
    let mut d = prompting();
    d.handle(Event::UserAccepted {
        prompt_id: 1,
        at_ms: 6_000,
    });
    d.handle(tick(true, true, 7_000));
    assert!(d.handle(Event::RecordingFailed { at_ms: 8_000 }).is_empty());
    assert_eq!(d.state(), DetectionState::Declined { quiet_since: None });
    for t in (9_000..200_000).step_by(1_000) {
        assert!(d.handle(tick(true, true, t)).is_empty());
    }
}

#[test]
fn recording_failed_after_call_goes_idle() {
    let mut d = Detector::new(DetectionConfig::default());
    d.handle(tick(false, false, 0));
    d.handle(Event::ManualStart { at_ms: 0 });
    assert!(d.handle(Event::RecordingFailed { at_ms: 1_000 }).is_empty());
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn recording_failed_while_ending_and_when_idle() {
    let mut d = prompting();
    d.handle(Event::UserAccepted {
        prompt_id: 1,
        at_ms: 6_000,
    });
    d.handle(tick(true, false, 7_000));
    assert!(d.handle(Event::RecordingFailed { at_ms: 8_000 }).is_empty());
    assert_eq!(d.state(), DetectionState::Idle);
    // not recording: no-op
    let mut d = prompting();
    assert!(d.handle(Event::RecordingFailed { at_ms: 6_000 }).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Prompting {
            since: 5_000,
            prompt_id: 1
        }
    );
}

// ---------------------------------------------------------------------------
// Exhaustive consent property
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Step {
    /// Tick with (teams_running, teams_input_active) after advancing time.
    Tick(bool, bool, Millis),
    AcceptCurrent,
    AcceptLate,
    AcceptWrongId,
    Decline,
    ManualStart,
    ManualStop,
    Failed,
}

const STEPS: [Step; 12] = [
    Step::Tick(true, true, 5_000),
    Step::Tick(true, true, 61_000),
    Step::Tick(true, false, 1_000),
    Step::Tick(true, false, 31_000),
    Step::Tick(false, false, 1_000),
    Step::AcceptCurrent,
    Step::AcceptLate,
    Step::AcceptWrongId,
    Step::Decline,
    Step::ManualStart,
    Step::ManualStop,
    Step::Failed,
];

/// What the shell would observe.
#[derive(Clone, Copy)]
struct Model {
    now: Millis,
    recording: bool,
    /// Prompt currently shown (id, shown_at).
    shown: Option<(u64, Millis)>,
}

fn explore(d: &Detector, m: Model, depth: usize, path: &mut Vec<Step>, visited: &mut u64) {
    if depth == 0 {
        return;
    }
    let cfg = DetectionConfig::default();
    for step in STEPS {
        let mut d = d.clone();
        let mut m = m;
        let shown_id = m.shown.map_or(0, |(id, _)| id);
        let event = match step {
            Step::Tick(r, i, dt) => {
                m.now += dt;
                tick(r, i, m.now)
            }
            Step::AcceptCurrent => Event::UserAccepted {
                prompt_id: shown_id,
                at_ms: m.now,
            },
            Step::AcceptLate => Event::UserAccepted {
                prompt_id: shown_id,
                at_ms: m.now + cfg.prompt_timeout_ms,
            },
            Step::AcceptWrongId => Event::UserAccepted {
                prompt_id: shown_id + 1000,
                at_ms: m.now,
            },
            Step::Decline => Event::UserDeclined {
                prompt_id: shown_id,
                at_ms: m.now,
            },
            Step::ManualStart => Event::ManualStart { at_ms: m.now },
            Step::ManualStop => Event::ManualStop { at_ms: m.now },
            Step::Failed => Event::RecordingFailed { at_ms: m.now },
        };
        let before = d.state();
        let actions = d.handle(event);
        path.push(step);
        *visited += 1;

        if matches!(event, Event::RecordingFailed { .. }) {
            m.recording = false; // the recorder died on its own
        }
        let mut just_dismissed: Option<(u64, Millis)> = None;
        for a in &actions {
            match *a {
                Action::StartRecording { origin } => {
                    assert!(!m.recording, "double start: {path:?}");
                    m.recording = true;
                    match origin {
                        RecordingOrigin::Auto => {
                            let Event::UserAccepted { prompt_id, at_ms } = event else {
                                panic!("auto start without accept: {path:?}");
                            };
                            // the accept dismisses the prompt just before starting
                            let (id, shown_at) = m
                                .shown
                                .or(just_dismissed)
                                .unwrap_or_else(|| panic!("no prompt shown: {path:?}"));
                            assert_eq!(prompt_id, id, "{path:?}");
                            assert!(
                                at_ms - shown_at < cfg.prompt_timeout_ms,
                                "late accept: {path:?}"
                            );
                            assert!(
                                matches!(before, DetectionState::Prompting { .. }),
                                "{path:?}"
                            );
                        }
                        RecordingOrigin::Manual => {
                            assert!(matches!(event, Event::ManualStart { .. }), "{path:?}");
                        }
                    }
                }
                Action::StopRecording => {
                    assert!(m.recording, "stop without start: {path:?}");
                    m.recording = false;
                }
                Action::ShowPrompt { prompt_id } => {
                    assert!(!m.recording, "prompt while recording: {path:?}");
                    assert!(m.shown.is_none(), "two prompts: {path:?}");
                    m.shown = Some((prompt_id, m.now));
                }
                Action::DismissPrompt => {
                    assert!(m.shown.is_some(), "dismiss without prompt: {path:?}");
                    just_dismissed = m.shown.take();
                }
                Action::NotifyEnded => {}
            }
        }
        // leaving Prompting must always tell the UI to close the prompt window
        assert!(
            !(m.shown.is_some() && !matches!(d.state(), DetectionState::Prompting { .. })),
            "prompt left open after leaving Prompting: {path:?}"
        );
        // recording flag must agree with the detector state
        let rec_state = matches!(
            d.state(),
            DetectionState::Recording { .. } | DetectionState::Ending { .. }
        );
        assert_eq!(rec_state, m.recording, "state/model mismatch: {path:?}");

        explore(&d, m, depth - 1, path, visited);
        path.pop();
    }
}

#[test]
fn consent_invariants_hold_for_all_short_sequences() {
    let d = Detector::new(DetectionConfig::default());
    let m = Model {
        now: 0,
        recording: false,
        shown: None,
    };
    let mut visited = 0;
    explore(&d, m, 6, &mut Vec::new(), &mut visited);
    assert_eq!(visited, (1..=6).map(|k| 12u64.pow(k)).sum::<u64>());
}
