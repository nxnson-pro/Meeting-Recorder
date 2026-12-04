//! Retention planning. Pure: decides what to delete, the shell deletes it.
//!
//! Because deletion is irreversible, the planner is defensive:
//! * only folders directly under `meetings_root` whose name is a valid
//!   [`MeetingId`] are ever planned;
//! * records with `ended_at < started_at` (corrupt metadata) are skipped;
//! * if the wall clock moved backwards or jumped forward by more than
//!   `max_clock_jump_days` since the last run, nothing is planned
//!   ([`CoreError::ClockAnomaly`]). The caller should then record `now` as
//!   the new `last_run` and skip this run, so a single stable interval is
//!   needed before deleting again;
//! * at most `max_meeting_deletions_per_run` whole meetings are deleted per
//!   run (list meetings oldest first so the oldest go first).

use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, FixedOffset};

use crate::error::{CoreError, Result};
use crate::meeting_id::MeetingId;

/// User retention settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Delete audio files this many days after the meeting ended
    /// (`None` = keep forever).
    pub delete_audio_after_days: Option<u32>,
    /// Delete the whole meeting folder this many days after it ended
    /// (`None` = keep forever).
    pub delete_meeting_after_days: Option<u32>,
    /// Upper bound on whole-meeting deletions in one run.
    pub max_meeting_deletions_per_run: usize,
    /// Larger forward jumps since the last run are treated as a clock fault.
    pub max_clock_jump_days: u32,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            delete_audio_after_days: Some(30),
            delete_meeting_after_days: None,
            max_meeting_deletions_per_run: 5,
            max_clock_jump_days: 7,
        }
    }
}

/// What the planner needs to know about a stored meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingRecord {
    pub dir: PathBuf,
    pub started_at: DateTime<FixedOffset>,
    /// `None` while recording or if unknown: such meetings are never touched.
    pub ended_at: Option<DateTime<FixedOffset>>,
    pub has_audio: bool,
    /// Transcription has completed. Audio of unprocessed meetings is kept so
    /// a failed or pending job can still be retried.
    pub processed: bool,
}

/// A deletion to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedDeletion {
    /// Delete only the audio files inside `dir`.
    Audio { dir: PathBuf },
    /// Delete the whole meeting folder.
    Meeting { dir: PathBuf },
}

/// Plans deletions (see the module docs for the safety rules). A meeting due
/// for full deletion yields only [`PlannedDeletion::Meeting`]; one that
/// ended after `now` is kept.
pub fn plan_retention(
    meetings_root: &Path,
    meetings: &[MeetingRecord],
    now: DateTime<FixedOffset>,
    last_run: Option<DateTime<FixedOffset>>,
    policy: &RetentionPolicy,
) -> Result<Vec<PlannedDeletion>> {
    if let Some(last) = last_run {
        if now < last {
            return Err(CoreError::ClockAnomaly(
                "clock moved backwards since last run",
            ));
        }
        if now - last > Duration::days(i64::from(policy.max_clock_jump_days)) {
            return Err(CoreError::ClockAnomaly(
                "clock jumped forward since last run",
            ));
        }
    }
    let due = |age: Duration, days: Option<u32>| {
        days.is_some_and(|d| age >= Duration::days(i64::from(d)))
    };
    let mut meeting_deletions = 0usize;
    let mut plan = Vec::new();
    for m in meetings {
        let Some(ended_at) = m.ended_at else { continue };
        if ended_at < m.started_at || !is_meeting_dir(meetings_root, &m.dir) {
            continue;
        }
        let age = now.signed_duration_since(ended_at);
        if age < Duration::zero() {
            continue;
        }
        let dir = m.dir.clone();
        if due(age, policy.delete_meeting_after_days)
            && meeting_deletions < policy.max_meeting_deletions_per_run
        {
            meeting_deletions += 1;
            plan.push(PlannedDeletion::Meeting { dir });
        } else if m.has_audio && m.processed && due(age, policy.delete_audio_after_days) {
            plan.push(PlannedDeletion::Audio { dir });
        }
    }
    Ok(plan)
}

/// `dir` is `<root>/<valid MeetingId>`.
fn is_meeting_dir(root: &Path, dir: &Path) -> bool {
    dir.parent() == Some(root)
        && dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| MeetingId::parse(n).is_ok())
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
