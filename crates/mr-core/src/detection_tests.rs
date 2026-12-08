use super::*;
use Action::*;

fn snap(teams_running: bool, teams_input_active: bool, at_ms: Millis) -> Event {
    Event::Tick(SignalSnapshot {
        teams_running,
        teams_input_active,
        own_input_active: false,
        at_ms,
    })
}
fn on(at: Millis) -> Event {
    snap(true, true, at)
}
fn quiet(at: Millis) -> Event {
    snap(true, false, at)
}
fn gone(at: Millis) -> Event {
    snap(false, false, at)
}
fn det() -> Detector {
    Detector::new(DetectionConfig::default())
}
/// Drives a detector into Prompting at t=5000.
fn prompting() -> Detector {
    let mut d = det();
    d.handle(on(0));
    assert_eq!(d.handle(on(5_000)), vec![ShowPrompt { prompt_id: 1 }]);
    d
}
/// Drives a detector into an Auto recording started at t=6000.
fn recording_auto() -> Detector {
    let mut d = prompting();
    d.handle(on(6_000));
    assert_eq!(
        d.handle(Event::UserAccepted {
            prompt_id: 1,
            at_ms: 6_000
        }),
        vec![
            DismissPrompt,
            StartRecording {
                origin: RecordingOrigin::Auto
            }
        ]
    );
    d
}

#[test]
fn default_config_values() {
    let c = DetectionConfig::default();
    assert_eq!(
        (c.start_debounce_ms, c.end_grace_ms, c.prompt_timeout_ms),
        (5_000, 30_000, 60_000)
    );
}

#[test]
fn starts_idle_and_stays_idle_without_teams() {
    let mut d = det();
    assert_eq!(d.state(), DetectionState::Idle);
    assert!(d.handle(gone(0)).is_empty());
    assert!(d.handle(quiet(1_000)).is_empty());
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn teams_mic_enters_candidate_without_prompting() {
    let mut d = det();
    assert!(d.handle(on(100)).is_empty());
    assert_eq!(d.state(), DetectionState::Candidate { since: 100 });
    assert!(d.handle(on(5_099)).is_empty());
}

#[test]
fn prompts_after_continuous_debounce() {
    let mut d = det();
    d.handle(on(100));
    assert_eq!(d.handle(on(5_100)), vec![ShowPrompt { prompt_id: 1 }]);
    assert_eq!(
        d.state(),
        DetectionState::Prompting {
            since: 5_100,
            prompt_id: 1
        }
    );
}

#[test]
fn zero_debounce_prompts_on_first_tick() {
    let mut d = Detector::new(DetectionConfig {
        start_debounce_ms: 0,
        ..Default::default()
    });
    assert_eq!(d.handle(on(0)), vec![ShowPrompt { prompt_id: 1 }]);
}

#[test]
fn mic_drop_before_debounce_returns_to_idle_and_restarts_timer() {
    let mut d = det();
    d.handle(on(0));
    assert!(d.handle(quiet(3_000)).is_empty());
    assert_eq!(d.state(), DetectionState::Idle);
    assert!(d.handle(on(4_000)).is_empty());
    assert!(d.handle(on(8_999)).is_empty());
    assert_eq!(d.handle(on(9_000)), vec![ShowPrompt { prompt_id: 1 }]);
}

#[test]
fn own_input_alone_is_never_a_teams_signal() {
    let mut d = det();
    for t in [0, 10_000, 20_000] {
        let ev = Event::Tick(SignalSnapshot {
            teams_running: true,
            teams_input_active: false,
            own_input_active: true,
            at_ms: t,
        });
        assert!(d.handle(ev).is_empty());
    }
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn teams_input_flag_without_process_is_ignored() {
    let mut d = det();
    d.handle(snap(false, true, 0));
    assert!(d.handle(snap(false, true, 10_000)).is_empty());
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn accept_starts_auto_recording() {
    let d = recording_auto();
    assert_eq!(
        d.state(),
        DetectionState::Recording {
            origin: RecordingOrigin::Auto,
            since: 6_000
        }
    );
}

#[test]
fn prompt_timeout_is_a_decline_and_never_records() {
    let mut d = prompting();
    assert!(d.handle(on(64_999)).is_empty());
    let acts = d.handle(on(65_000));
    assert_eq!(acts, vec![DismissPrompt]);
    assert!(!acts.iter().any(|a| matches!(a, StartRecording { .. })));
    assert!(matches!(d.state(), DetectionState::Declined { .. }));
}

#[test]
fn late_accept_after_timeout_is_ignored() {
    let mut d = prompting();
    d.handle(on(65_000));
    assert!(d
        .handle(Event::UserAccepted {
            prompt_id: 1,
            at_ms: 65_000
        })
        .is_empty());
    assert!(matches!(d.state(), DetectionState::Declined { .. }));
}

#[test]
fn decline_suppresses_prompts_for_the_rest_of_the_meeting() {
    let mut d = prompting();
    assert_eq!(
        d.handle(Event::UserDeclined {
            prompt_id: 1,
            at_ms: 5_500
        }),
        vec![DismissPrompt],
        "answering must close the prompt window"
    );
    for t in (6_000..200_000).step_by(1_000) {
        assert!(d.handle(on(t)).is_empty());
    }
    assert!(matches!(d.state(), DetectionState::Declined { .. }));
}

#[test]
fn decline_survives_brief_mute_within_grace() {
    let mut d = prompting();
    d.handle(Event::UserDeclined {
        prompt_id: 1,
        at_ms: 5_500,
    });
    d.handle(quiet(10_000));
    d.handle(quiet(39_999));
    assert!(d.handle(on(40_000)).is_empty());
    assert!(d.handle(on(50_000)).is_empty());
    assert!(matches!(
        d.state(),
        DetectionState::Declined { quiet_since: None }
    ));
}

#[test]
fn next_meeting_after_decline_prompts_again() {
    let mut d = prompting();
    d.handle(Event::UserDeclined {
        prompt_id: 1,
        at_ms: 5_500,
    });
    d.handle(quiet(10_000));
    d.handle(quiet(40_000));
    assert_eq!(d.state(), DetectionState::Idle);
    d.handle(on(100_000));
    assert_eq!(d.handle(on(105_000)), vec![ShowPrompt { prompt_id: 2 }]);
}

#[test]
fn teams_quitting_ends_declined_immediately() {
    let mut d = prompting();
    d.handle(Event::UserDeclined {
        prompt_id: 1,
        at_ms: 5_500,
    });
    d.handle(gone(7_000));
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn mic_drop_while_prompting_keeps_prompt() {
    let mut d = prompting();
    assert!(d.handle(quiet(6_000)).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Prompting {
            since: 5_000,
            prompt_id: 1
        }
    );
}

#[test]
fn teams_quitting_while_prompting_dismisses() {
    let mut d = prompting();
    assert_eq!(d.handle(gone(6_000)), vec![DismissPrompt]);
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn auto_recording_enters_ending_then_resumes_within_grace() {
    let mut d = recording_auto();
    assert!(d.handle(quiet(10_000)).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Ending {
            origin: RecordingOrigin::Auto,
            since: 10_000,
            recording_since: 6_000
        }
    );
    assert!(d.handle(on(39_999)).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Recording {
            origin: RecordingOrigin::Auto,
            since: 6_000
        }
    );
}

#[test]
fn auto_recording_stops_after_grace() {
    let mut d = recording_auto();
    d.handle(quiet(10_000));
    assert!(d.handle(quiet(39_999)).is_empty());
    assert_eq!(d.handle(quiet(40_000)), vec![StopRecording, NotifyEnded]);
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn teams_exit_while_recording_stops_immediately() {
    let mut d = recording_auto();
    assert_eq!(d.handle(gone(7_000)), vec![StopRecording, NotifyEnded]);
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn teams_exit_while_ending_stops_immediately() {
    let mut d = recording_auto();
    d.handle(quiet(10_000));
    assert_eq!(d.handle(gone(11_000)), vec![StopRecording, NotifyEnded]);
}

/// Drives a detector into a Manual recording started at t=0, no call around.
fn recording_manual() -> Detector {
    let mut d = det();
    d.handle(gone(0));
    assert_eq!(
        d.handle(Event::ManualStart { at_ms: 0 }),
        vec![StartRecording {
            origin: RecordingOrigin::Manual
        }]
    );
    d
}

#[test]
fn manual_recording_without_a_call_is_never_stopped_by_signals() {
    let mut d = recording_manual();
    for ev in [quiet(2_000), gone(3_000), quiet(100_000), gone(1_000_000)] {
        assert!(d.handle(ev).is_empty());
    }
    assert_eq!(
        d.state(),
        DetectionState::Recording {
            origin: RecordingOrigin::Manual,
            since: 0
        }
    );
    assert_eq!(
        d.handle(Event::ManualStop { at_ms: 0 }),
        vec![StopRecording]
    );
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn manual_recording_stops_after_its_call_ends() {
    let mut d = recording_manual();
    assert!(d.handle(on(1_000)).is_empty());
    assert!(d.handle(quiet(2_000)).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Ending {
            origin: RecordingOrigin::Manual,
            since: 2_000,
            recording_since: 0
        }
    );
    assert!(d.handle(quiet(31_999)).is_empty());
    assert_eq!(d.handle(quiet(32_000)), vec![StopRecording, NotifyEnded]);
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn manual_recording_resumes_as_manual_when_the_call_comes_back() {
    let mut d = recording_manual();
    d.handle(on(1_000));
    d.handle(quiet(2_000));
    assert!(d.handle(on(10_000)).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Recording {
            origin: RecordingOrigin::Manual,
            since: 0
        }
    );
}

#[test]
fn manual_recording_stops_when_the_call_app_quits() {
    let mut d = recording_manual();
    d.handle(on(1_000));
    assert_eq!(d.handle(gone(2_000)), vec![StopRecording, NotifyEnded]);
}

#[test]
fn a_call_seen_in_an_earlier_manual_recording_does_not_carry_over() {
    let mut d = recording_manual();
    d.handle(on(1_000));
    d.handle(Event::ManualStop { at_ms: 1_500 });
    d.handle(gone(2_000));
    d.handle(Event::ManualStart { at_ms: 3_000 });
    for ev in [quiet(4_000), gone(5_000), gone(100_000)] {
        assert!(d.handle(ev).is_empty());
    }
}

#[test]
fn manual_start_while_prompting_dismisses_and_records_manual() {
    let mut d = prompting();
    assert_eq!(
        d.handle(Event::ManualStart { at_ms: 0 }),
        vec![
            DismissPrompt,
            StartRecording {
                origin: RecordingOrigin::Manual
            }
        ]
    );
}

#[test]
fn manual_start_from_candidate_and_declined() {
    let mut d = det();
    d.handle(on(0));
    assert_eq!(
        d.handle(Event::ManualStart { at_ms: 0 }),
        vec![StartRecording {
            origin: RecordingOrigin::Manual
        }]
    );

    let mut d = prompting();
    d.handle(Event::UserDeclined {
        prompt_id: 1,
        at_ms: 5_500,
    });
    assert_eq!(
        d.handle(Event::ManualStart { at_ms: 0 }),
        vec![StartRecording {
            origin: RecordingOrigin::Manual
        }]
    );
}

#[test]
fn manual_start_while_recording_is_noop() {
    let mut d = recording_auto();
    assert!(d.handle(Event::ManualStart { at_ms: 0 }).is_empty());
    d.handle(quiet(10_000));
    assert!(d.handle(Event::ManualStart { at_ms: 0 }).is_empty());
}

#[test]
fn manual_stop_of_auto_recording_while_in_call_suppresses_reprompt() {
    let mut d = recording_auto();
    d.handle(on(20_000));
    assert_eq!(
        d.handle(Event::ManualStop { at_ms: 0 }),
        vec![StopRecording]
    );
    for t in (21_000..100_000).step_by(1_000) {
        assert!(d.handle(on(t)).is_empty());
    }
}

#[test]
fn manual_stop_while_ending_stops_without_notify() {
    let mut d = recording_auto();
    d.handle(quiet(10_000));
    assert_eq!(
        d.handle(Event::ManualStop { at_ms: 0 }),
        vec![StopRecording]
    );
}

#[test]
fn manual_stop_when_not_recording_is_noop() {
    let mut d = det();
    assert!(d.handle(Event::ManualStop { at_ms: 0 }).is_empty());
    let mut d = prompting();
    assert!(d.handle(Event::ManualStop { at_ms: 0 }).is_empty());
    assert_eq!(
        d.state(),
        DetectionState::Prompting {
            since: 5_000,
            prompt_id: 1
        }
    );
}

#[test]
fn user_answers_outside_prompting_are_ignored() {
    let mut d = det();
    assert!(d
        .handle(Event::UserAccepted {
            prompt_id: 1,
            at_ms: 0
        })
        .is_empty());
    assert!(d
        .handle(Event::UserDeclined {
            prompt_id: 1,
            at_ms: 5_500
        })
        .is_empty());
    assert_eq!(d.state(), DetectionState::Idle);
}

#[test]
fn origin_serializes_snake_case() {
    assert_eq!(
        serde_json::to_string(&RecordingOrigin::Auto)
            .ok()
            .as_deref(),
        Some("\"auto\"")
    );
}
