//! Post-processing job status persisted in `meta.json`, and crash recovery.

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

use crate::detection::RecordingOrigin;
use crate::error::{CoreError, Result};
use crate::meeting_id::MeetingId;
use crate::template::MeetingType;
use crate::transcript::{clean_speaker_name, SpeakerNames};

/// Current `meta.json` schema version. Files without a version are `0`.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;
/// Automatic resumes stop after this many attempts (crash loops, L6).
pub const MAX_AUTO_RESUME_ATTEMPTS: u32 = 3;
/// `meta.json` larger than this is rejected unparsed.
pub const MAX_META_BYTES: usize = 1024 * 1024;

/// A resumable pipeline stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// The app died while recording: repair/close the WAV files, then
    /// continue with transcription.
    FinalizeRecording,
    Transcribing,
    Summarizing,
}

/// Where a meeting is in the pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobStatus {
    /// Audio is being captured.
    Recording,
    /// Audio saved, nothing processed yet.
    Recorded,
    /// Whisper running. `total_chunks` may be 0 (all-silence recording).
    Transcribing { done_chunks: u32, total_chunks: u32 },
    /// Transcript written, summary pending.
    Transcribed,
    /// LLM running.
    Summarizing,
    /// Everything written.
    Done,
    /// A stage failed.
    Failed {
        stage: Stage,
        message: String,
        retryable: bool,
    },
}

/// Fraction `done / total` in `0.0..=1.0`; `0.0` when `total == 0`.
pub fn progress_fraction(done: u32, total: u32) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (f64::from(done.min(total)) / f64::from(total)) as f32
}

/// Contents of `meta.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeetingMeta {
    /// `0` for files written before versioning.
    #[serde(default)]
    pub schema_version: u32,
    pub id: String,
    pub title: String,
    pub started_at: DateTime<FixedOffset>,
    #[serde(default)]
    pub ended_at: Option<DateTime<FixedOffset>>,
    pub origin: RecordingOrigin,
    /// Offset applied to the system track to align it with the mic track.
    #[serde(default)]
    pub sync_offset_ms: i64,
    pub status: JobStatus,
    /// Automatic resume attempts so far.
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub whisper_model: Option<String>,
    #[serde(default)]
    pub llm_model: Option<String>,
    /// Note template.
    #[serde(default)]
    pub meeting_type: MeetingType,
    /// Names given to the two speakers.
    #[serde(default)]
    pub speaker_names: SpeakerNames,
    /// Meeting app the call came from ("Zoom", "Microsoft Teams"…), if known.
    #[serde(default)]
    pub source_app: Option<String>,
    /// The next transcription must not reuse anything from `live/` (a re-run): the job
    /// deletes it (under the heavy lock) before transcribing and clears this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh_transcript: bool,
}

impl MeetingMeta {
    /// Serialises to pretty JSON for `meta.json`.
    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Parses `meta.json`; inputs over [`MAX_META_BYTES`] are rejected.
    /// Call [`MeetingMeta::validate`] before trusting the contents.
    pub fn from_json(json: &str) -> Result<Self> {
        if json.len() > MAX_META_BYTES {
            return Err(CoreError::TooLarge {
                limit: MAX_META_BYTES,
            });
        }
        Ok(serde_json::from_str(json)?)
    }

    /// Checks invariants of untrusted metadata: the id is a valid
    /// [`MeetingId`], the schema is not from the future, models (when set)
    /// are in `allowed_models`, `ended_at >= started_at`, and transcription
    /// progress is consistent.
    pub fn validate(&self, allowed_models: &[&str]) -> Result<()> {
        MeetingId::parse(&self.id)?;
        if self.schema_version > CURRENT_SCHEMA_VERSION {
            return Err(CoreError::InvalidMeta(
                "schema version is newer than supported",
            ));
        }
        let model_ok =
            |m: &Option<String>| m.as_deref().is_none_or(|m| allowed_models.contains(&m));
        if !model_ok(&self.whisper_model) || !model_ok(&self.llm_model) {
            return Err(CoreError::InvalidMeta("model is not in the allowlist"));
        }
        // whisper never needs more than a few seconds; this bound keeps sample math sane
        if self.sync_offset_ms.unsigned_abs() > 600_000 {
            return Err(CoreError::InvalidMeta("sync offset out of range"));
        }
        let names = &self.speaker_names;
        if clean_speaker_name(&names.me) != names.me
            || clean_speaker_name(&names.others) != names.others
        {
            return Err(CoreError::InvalidMeta("speaker name is not clean"));
        }
        if self
            .source_app
            .as_ref()
            .is_some_and(|a| a.len() > 64 || a.chars().any(char::is_control))
        {
            return Err(CoreError::InvalidMeta("source app is invalid"));
        }
        if self.ended_at.is_some_and(|end| end < self.started_at) {
            return Err(CoreError::InvalidMeta("ended_at is before started_at"));
        }
        if let JobStatus::Transcribing {
            done_chunks,
            total_chunks,
        } = self.status
        {
            if done_chunks > total_chunks {
                return Err(CoreError::InvalidMeta("done_chunks exceeds total_chunks"));
            }
        }
        Ok(())
    }
}

/// The stage to (re)run after an app restart, or `None` if nothing to do.
///
/// Interrupted stages restart from scratch. Returns `None` for `Done`,
/// non-retryable failures, and once `attempts` reaches
/// [`MAX_AUTO_RESUME_ATTEMPTS`] (the user must retry manually).
pub fn next_stage_on_resume(status: &JobStatus, attempts: u32) -> Option<Stage> {
    if attempts >= MAX_AUTO_RESUME_ATTEMPTS {
        return None;
    }
    match status {
        JobStatus::Recording => Some(Stage::FinalizeRecording),
        JobStatus::Recorded | JobStatus::Transcribing { .. } => Some(Stage::Transcribing),
        JobStatus::Transcribed | JobStatus::Summarizing => Some(Stage::Summarizing),
        JobStatus::Done => None,
        JobStatus::Failed {
            stage, retryable, ..
        } => retryable.then_some(*stage),
    }
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
