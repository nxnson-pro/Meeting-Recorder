//! Teams meeting detection state machine.
//!
//! The OS layer samples signals periodically and feeds them in as
//! [`Event::Tick`]; the UI feeds in user decisions. The machine answers with
//! [`Action`]s for the shell to perform. It never records without consent:
//! a prompt that times out counts as a decline.
//!
//! Design notes:
//! * Only `teams_running && teams_input_active` counts as a Teams signal;
//!   `own_input_active` (our own capture) is ignored to avoid feedback loops.
//! * A mic drop while the prompt is shown keeps the prompt open (the user may
//!   still accept); Teams quitting dismisses it.
//! * `Declined` lasts until Teams has been off the mic for `end_grace_ms`
//!   (or quits), so a brief mute/unmute does not re-prompt.
//! * `ManualStop` while Teams is still on the mic moves to `Declined`, so the
//!   user is not immediately re-prompted for the meeting they just stopped.
//! * `ManualStart` while already recording is a no-op.
//! * Every prompt has a unique `prompt_id`; answers to any other prompt are
//!   ignored, and an accept arriving at or after the prompt timeout (by its
//!   own `at_ms`) is treated as a decline.
//! * `RecordingFailed` ends the recording without prompting again for the
//!   same meeting (no prompt/fail loop).
//! * A manual recording ends on its own only once a call was seen during it and
//!   that call then ended (grace, or the app quit). A manual recording with no
//!   call in it (an in-person meeting) runs until the user stops it.

use serde::{Deserialize, Serialize};

use crate::clock::{elapsed, Millis};

/// One sample of OS-level signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SignalSnapshot {
    /// A Microsoft Teams process is running.
    pub teams_running: bool,
    /// Teams currently holds an active microphone input stream.
    pub teams_input_active: bool,
    /// Our own app currently holds a microphone input stream.
    pub own_input_active: bool,
    /// Monotonic sample time.
    pub at_ms: Millis,
}

impl SignalSnapshot {
    /// True when Teams is actively using the microphone.
    pub fn teams_in_call(&self) -> bool {
        self.teams_running && self.teams_input_active
    }
}

/// Who started a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingOrigin {
    /// Started after the user accepted an auto-detection prompt.
    Auto,
    /// Started explicitly by the user.
    Manual,
}

/// Detector state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionState {
    /// Nothing happening.
    Idle,
    /// Teams is on the mic since `since`, waiting for the debounce.
    Candidate { since: Millis },
    /// Consent prompt `prompt_id` shown at `since`.
    Prompting { since: Millis, prompt_id: u64 },
    /// Recording started at `since`.
    Recording {
        origin: RecordingOrigin,
        since: Millis,
    },
    /// Recording whose call released the mic at `since`. Recording started
    /// at `recording_since`.
    Ending {
        origin: RecordingOrigin,
        since: Millis,
        recording_since: Millis,
    },
    /// User declined (or prompt timed out). `quiet_since` is when Teams last
    /// went off the mic, if it currently is.
    Declined { quiet_since: Option<Millis> },
}

/// Input to the detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Periodic signal sample.
    Tick(SignalSnapshot),
    /// User clicked "record" on prompt `prompt_id`.
    UserAccepted { prompt_id: u64, at_ms: Millis },
    /// User clicked "don't record" on prompt `prompt_id`.
    UserDeclined { prompt_id: u64, at_ms: Millis },
    /// User started recording from the menu.
    ManualStart { at_ms: Millis },
    /// User stopped recording from the menu.
    ManualStop { at_ms: Millis },
    /// The recorder failed (device lost, disk full...) and has stopped.
    RecordingFailed { at_ms: Millis },
}

/// Side effects requested by the detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Show consent prompt `prompt_id`; answers must echo the id.
    ShowPrompt { prompt_id: u64 },
    /// Hide the consent prompt.
    DismissPrompt,
    /// Begin recording.
    StartRecording { origin: RecordingOrigin },
    /// Stop recording.
    StopRecording,
    /// Tell the user the meeting ended and the recording was saved.
    NotifyEnded,
}

/// Timing configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectionConfig {
    /// Teams must hold the mic this long before we prompt.
    pub start_debounce_ms: Millis,
    /// Grace period after Teams releases the mic before stopping.
    pub end_grace_ms: Millis,
    /// Unanswered prompts are treated as a decline after this long.
    pub prompt_timeout_ms: Millis,
}

impl Default for DetectionConfig {
    fn default() -> Self {
        Self {
            start_debounce_ms: 5_000,
            end_grace_ms: 30_000,
            prompt_timeout_ms: 60_000,
        }
    }
}

/// The detection state machine.
#[derive(Debug, Clone)]
pub struct Detector {
    config: DetectionConfig,
    state: DetectionState,
    last: Option<SignalSnapshot>,
    next_prompt_id: u64,
    /// A call was seen during the current manual recording.
    manual_call_seen: bool,
}

impl Detector {
    /// New detector in [`DetectionState::Idle`].
    pub fn new(config: DetectionConfig) -> Self {
        Self {
            config,
            state: DetectionState::Idle,
            last: None,
            next_prompt_id: 1,
            manual_call_seen: false,
        }
    }

    /// Current state.
    pub fn state(&self) -> DetectionState {
        self.state
    }

    /// Feeds one event and returns the actions to perform, in order.
    pub fn handle(&mut self, event: Event) -> Vec<Action> {
        match event {
            Event::Tick(snap) => {
                self.last = Some(snap);
                self.on_tick(snap)
            }
            Event::UserAccepted { prompt_id, at_ms } => self.on_accept(prompt_id, at_ms),
            Event::UserDeclined { prompt_id, .. } => self.on_decline(prompt_id),
            Event::ManualStart { at_ms } => self.on_manual_start(at_ms),
            Event::ManualStop { .. } => self.on_manual_stop(),
            Event::RecordingFailed { .. } => self.on_recording_failed(),
        }
    }

    /// Declined if Teams is (as far as we know) still in a call, else Idle.
    fn idle_or_declined(&self) -> DetectionState {
        if self.last.is_some_and(|s| s.teams_in_call()) {
            DetectionState::Declined { quiet_since: None }
        } else {
            DetectionState::Idle
        }
    }

    fn on_tick(&mut self, snap: SignalSnapshot) -> Vec<Action> {
        use DetectionState as S;
        let now = snap.at_ms;
        let in_call = snap.teams_in_call();
        let cfg = self.config;
        match self.state {
            S::Idle => {
                if in_call {
                    self.state = S::Candidate { since: now };
                    return self.on_tick(snap);
                }
                Vec::new()
            }
            S::Candidate { since } => {
                if !in_call {
                    self.state = S::Idle;
                    Vec::new()
                } else if elapsed(since, now) >= cfg.start_debounce_ms {
                    let prompt_id = self.next_prompt_id;
                    self.next_prompt_id = self.next_prompt_id.wrapping_add(1);
                    self.state = S::Prompting {
                        since: now,
                        prompt_id,
                    };
                    vec![Action::ShowPrompt { prompt_id }]
                } else {
                    Vec::new()
                }
            }
            S::Prompting { since, .. } => {
                if !snap.teams_running {
                    self.state = S::Idle;
                    vec![Action::DismissPrompt]
                } else if elapsed(since, now) >= cfg.prompt_timeout_ms {
                    self.state = S::Declined { quiet_since: None };
                    vec![Action::DismissPrompt]
                } else {
                    Vec::new()
                }
            }
            S::Recording {
                origin: RecordingOrigin::Manual,
                since,
            } => {
                if in_call {
                    self.manual_call_seen = true;
                    Vec::new()
                } else if !self.manual_call_seen {
                    Vec::new()
                } else if !snap.teams_running {
                    self.stop_auto()
                } else {
                    self.state = S::Ending {
                        origin: RecordingOrigin::Manual,
                        since: now,
                        recording_since: since,
                    };
                    Vec::new()
                }
            }
            S::Recording {
                origin: RecordingOrigin::Auto,
                since,
            } => {
                if !snap.teams_running {
                    self.stop_auto()
                } else if !in_call {
                    self.state = S::Ending {
                        origin: RecordingOrigin::Auto,
                        since: now,
                        recording_since: since,
                    };
                    Vec::new()
                } else {
                    Vec::new()
                }
            }
            S::Ending {
                origin,
                since,
                recording_since,
            } => {
                if !snap.teams_running || (elapsed(since, now) >= cfg.end_grace_ms && !in_call) {
                    self.stop_auto()
                } else if in_call {
                    self.state = S::Recording {
                        origin,
                        since: recording_since,
                    };
                    Vec::new()
                } else {
                    Vec::new()
                }
            }
            S::Declined { quiet_since } => {
                if !snap.teams_running {
                    self.state = S::Idle;
                } else if in_call {
                    self.state = S::Declined { quiet_since: None };
                } else {
                    let q = quiet_since.unwrap_or(now);
                    self.state = if elapsed(q, now) >= cfg.end_grace_ms {
                        S::Idle
                    } else {
                        S::Declined {
                            quiet_since: Some(q),
                        }
                    };
                }
                Vec::new()
            }
        }
    }

    fn stop_auto(&mut self) -> Vec<Action> {
        self.state = DetectionState::Idle;
        vec![Action::StopRecording, Action::NotifyEnded]
    }

    /// `Some(since)` if the current prompt is `id`.
    fn prompt_since(&self, id: u64) -> Option<Millis> {
        match self.state {
            DetectionState::Prompting { since, prompt_id } if prompt_id == id => Some(since),
            _ => None,
        }
    }

    fn on_accept(&mut self, id: u64, at_ms: Millis) -> Vec<Action> {
        let Some(since) = self.prompt_since(id) else {
            return Vec::new();
        };
        if elapsed(since, at_ms) >= self.config.prompt_timeout_ms {
            self.state = DetectionState::Declined { quiet_since: None };
            return vec![Action::DismissPrompt];
        }
        let origin = RecordingOrigin::Auto;
        self.state = DetectionState::Recording {
            origin,
            since: at_ms,
        };
        // The answer closes the prompt window; then recording starts.
        vec![Action::DismissPrompt, Action::StartRecording { origin }]
    }

    fn on_decline(&mut self, id: u64) -> Vec<Action> {
        if self.prompt_since(id).is_some() {
            self.state = DetectionState::Declined { quiet_since: None };
            return vec![Action::DismissPrompt];
        }
        Vec::new()
    }

    fn on_recording_failed(&mut self) -> Vec<Action> {
        if matches!(
            self.state,
            DetectionState::Recording { .. } | DetectionState::Ending { .. }
        ) {
            self.state = self.idle_or_declined();
        }
        Vec::new()
    }

    fn on_manual_start(&mut self, at_ms: Millis) -> Vec<Action> {
        let origin = RecordingOrigin::Manual;
        let start = Action::StartRecording { origin };
        let actions = match self.state {
            DetectionState::Recording { .. } | DetectionState::Ending { .. } => return Vec::new(),
            DetectionState::Prompting { .. } => vec![Action::DismissPrompt, start],
            _ => vec![start],
        };
        self.manual_call_seen = false;
        self.state = DetectionState::Recording {
            origin,
            since: at_ms,
        };
        actions
    }

    fn on_manual_stop(&mut self) -> Vec<Action> {
        if !matches!(
            self.state,
            DetectionState::Recording { .. } | DetectionState::Ending { .. }
        ) {
            return Vec::new();
        }
        self.state = self.idle_or_declined();
        vec![Action::StopRecording]
    }
}

#[cfg(test)]
#[path = "detection_tests.rs"]
mod tests;
