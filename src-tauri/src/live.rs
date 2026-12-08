//! Processing while recording: one low-priority thread per recording transcribes the closed
//! chunks of the growing WAVs into `<meeting>/live/` every [`TICK`], and on macOS proofreads
//! and pre-summarises the stable part of the transcript, so the job after stop only does
//! the tail. Never touches the recording itself; any error only skips a tick.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mr_ai::correct::{correct_segments_cached, pending_batches, BatchLimit, ProofreadCache};
use mr_ai::incremental::{provisional_segments, step_track, LiveDir, LiveInfo};
use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::ollama::{ChatModel, OllamaClient, DEFAULT_PORT};
use mr_ai::summary::{map_cache_key, premap_closed_parts, DirMapCache, MapCache};
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};
use mr_ai::{AiError, Transcriber};
use mr_audio::SyncProbe;
use mr_core::chunking::CloseMode;
use mr_core::job::JobStatus;
use mr_core::live::stable_prefix;
use mr_core::mapreduce::{split_into_parts, DEFAULT_PART_BUDGET_TOKENS};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::prompt::ChatMessage;
use mr_core::prompt::{map_messages_with, map_result_schema_with};
use mr_core::template::SummaryOptions;
use mr_core::transcript::RawSegment;
use mr_core::transcript::{relabel_plain_text, to_plain_text, Segment, Speaker};
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::jobs::{live_info, summary_options, whisper_options};
use crate::recording::{read_meta, update_meta_info};
use crate::settings::{Settings, SettingsStore};

/// Time between two passes over the growing tracks.
const TICK: Duration = Duration::from_secs(20);
/// The stop flag is checked this often while waiting.
const SLICE: Duration = Duration::from_millis(250);
/// Without a new closed map part, pending proofreading waits this long between LLM steps.
const LLM_INTERVAL: Duration = Duration::from_secs(300);
/// LLM calls per tick, so the heavy slot is released regularly.
const MAX_PROOFREAD_BATCHES: usize = 6;
const MAX_MAP_PARTS: usize = 2;

/// The live worker of the recording in progress.
pub struct LiveHandle {
    stop: Arc<AtomicBool>,
}

impl LiveHandle {
    /// Starts the worker for the meeting in `root/id`; `None` if the thread cannot start
    /// (recording goes on without it).
    pub fn spawn(app: AppHandle, root: &Path, id: MeetingId, sync: SyncProbe) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let models = app.path().app_data_dir().ok()?.join("models");
        let worker = Worker {
            app,
            dir: root.join(id.as_str()),
            root: root.to_owned(),
            id,
            models,
            sync,
            stop: Arc::clone(&stop),
            whisper: None,
            vad: None,
            offset_saved: false,
            last_llm: Instant::now(),
        };
        std::thread::Builder::new()
            .name("live".into())
            .spawn(move || worker.run())
            .map_err(|e| eprintln!("live worker not started: {e}"))
            .ok()?;
        Some(Self { stop })
    }

    /// Tells the worker to stop (whisper aborts at its next check). Never waits: the job
    /// after stop takes the heavy lock, which the worker releases on its way out.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

struct Worker {
    app: AppHandle,
    root: PathBuf,
    id: MeetingId,
    dir: PathBuf,
    models: PathBuf,
    sync: SyncProbe,
    stop: Arc<AtomicBool>,
    /// Loaded model and the fingerprint it was loaded for.
    whisper: Option<(LiveInfo, WhisperTranscriber)>,
    vad: Option<SileroVad>,
    offset_saved: bool,
    /// When the LLM step last ran (worker start at first).
    last_llm: Instant,
}

/// What the worker does after an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    Exit,
}

/// Stopped, or a model is missing (no tick can succeed): exit. Anything else: next tick.
fn after_error(e: &AiError) -> Flow {
    match e {
        AiError::Cancelled | AiError::ModelMissing(_) | AiError::ModelChecksum(_) => Flow::Exit,
        _ => Flow::Continue,
    }
}

/// Waits `total` in `slice` steps; false as soon as `stop` is set.
fn sleep_unless_stopped(stop: &AtomicBool, total: Duration, slice: Duration) -> bool {
    let until = Instant::now() + total;
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let now = Instant::now();
        if now >= until {
            return true;
        }
        std::thread::sleep(slice.min(until - now));
    }
}

impl Worker {
    fn run(mut self) {
        mr_platform::lower_current_thread_priority();
        while sleep_unless_stopped(&self.stop, TICK, SLICE) {
            let Err(e) = self.tick() else { continue };
            if after_error(&e) == Flow::Exit {
                if !matches!(e, AiError::Cancelled) {
                    eprintln!("live processing off for {}: {e}", self.id.as_str());
                }
                return;
            }
            eprintln!("live processing tick for {}: {e}", self.id.as_str());
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn check_stop(&self) -> mr_ai::Result<()> {
        if self.stopped() {
            return Err(AiError::Cancelled);
        }
        Ok(())
    }

    fn tick(&mut self) -> mr_ai::Result<()> {
        if crate::storage::is_relocating() {
            return Ok(());
        }
        self.save_offset_once();
        let Some(_heavy) = crate::heavy::try_lock() else {
            return Ok(());
        };
        self.check_stop()?;
        let settings = self.app.state::<SettingsStore>().get();
        if !settings.live_processing {
            self.whisper = None; // turned off mid-recording: give the memory back
            return Ok(());
        }
        let options = whisper_options(&settings.glossary, true);
        let live = LiveDir::open(&self.dir, &live_info(&options))?;
        self.transcribe_step(&live, options)?;
        if cfg!(target_os = "macos") {
            self.check_stop()?;
            self.llm_step(&live, &settings)?;
        }
        Ok(())
    }

    /// Writes the sync offset to meta.json once known, so a meeting resumed after a crash
    /// places the tracks as the live pass did.
    fn save_offset_once(&mut self) {
        let Some(offset) = (!self.offset_saved)
            .then(|| self.sync.live_sync_offset_ms())
            .flatten()
        else {
            return;
        };
        let saved = update_meta_info(&self.root, &self.id, |m| {
            if matches!(m.status, JobStatus::Recording) {
                m.sync_offset_ms = offset;
            }
            Ok(())
        });
        self.offset_saved = saved.is_ok();
    }

    /// Transcribes the chunks of each track that later audio cannot change.
    fn transcribe_step(&mut self, live: &LiveDir, options: WhisperOptions) -> mr_ai::Result<()> {
        let tracks: Vec<Speaker> = [
            (Speaker::Me, FileKind::Mic),
            (Speaker::Others, FileKind::System),
        ]
        .into_iter()
        .filter(|(_, kind)| meeting_file(&self.root, &self.id, *kind).exists())
        .map(|(s, _)| s)
        .collect();
        if tracks.is_empty() {
            return Ok(());
        }
        if self.vad.is_none() {
            let model = locate(&self.models, &SILERO_VAD)?;
            self.vad = Some(SileroVad::load(&model, options.threads)?);
        }
        let Some(vad) = self.vad.as_mut() else {
            return Ok(());
        };
        let info = live_info(&options);
        if self.whisper.as_ref().is_some_and(|(i, _)| *i != info) {
            self.whisper = None; // the glossary changed
        }
        let (models, stop) = (&self.models, &self.stop);
        let mut load = || load_whisper(models, options.clone(), stop);
        let mut whisper = LazyTranscriber {
            slot: &mut self.whisper,
            info,
            load: &mut load,
        };
        let should_stop = || stop.load(Ordering::SeqCst);
        for speaker in tracks {
            step_track(
                live,
                speaker,
                CloseMode::OPEN,
                &mut whisper,
                vad,
                &should_stop,
                &mut |_, _| {},
            )?;
        }
        Ok(())
    }

    /// Proofreads the stable prefix and summarises its closed map parts, when there is work
    /// and a local Ollama already answers (never started from here). Bounded per tick; the
    /// model is unloaded after the tick's last call.
    fn llm_step(&mut self, live: &LiveDir, settings: &Settings) -> mr_ai::Result<()> {
        let Some(plan) = self.llm_plan(live, settings)? else {
            return Ok(());
        };
        let mut client = OllamaClient::new(&settings.llm_model, DEFAULT_PORT)?;
        if !client.is_ready()? {
            return Ok(());
        }
        client.ensure_local_model()?;
        self.whisper = None; // free its memory for the LLM; reloaded on the next new chunk
        self.last_llm = Instant::now();
        self.check_stop()?;
        let stop = Arc::clone(&self.stop);
        let should_stop = move || stop.load(Ordering::SeqCst);
        let mut tracked = Tracked::new(&mut client);
        let result = run_llm(live, settings, &plan, &mut tracked, &should_stop);
        if tracked.needs_unload() {
            let _ = client.unload();
        }
        result
    }

    /// The stable prefix and note options, if LLM work is pending for them.
    fn llm_plan(&self, live: &LiveDir, settings: &Settings) -> mr_ai::Result<Option<LlmPlan>> {
        let offset = self.sync.live_sync_offset_ms().unwrap_or(0);
        let provisional = provisional_segments(live, offset)?;
        let prefix = stable_prefix(&provisional.segments, provisional.horizon_ms).to_vec();
        if prefix.is_empty() {
            return Ok(None);
        }
        // the user may rename speakers or pick a template while recording
        let Ok(meta) = read_meta(&self.root, &self.id) else {
            return Ok(None);
        };
        let opts = summary_options(&meta);
        let (draft, all_proofread) = if settings.correct_transcript {
            let cache = ProofreadCache::load(&live.proofread_path());
            apply_cached_proofreading(&prefix, &settings.glossary, &settings.llm_model, &cache)
        } else {
            (prefix.clone(), true)
        };
        let text = relabel_plain_text(&to_plain_text(&draft), &opts.speakers);
        let parts = closed_parts(
            &text,
            &opts,
            &settings.llm_model,
            &DirMapCache::new(live.map_dir()),
        );
        let due = llm_due(parts, all_proofread, self.last_llm.elapsed());
        Ok(due.then_some(LlmPlan { prefix, opts }))
    }
}

/// Loads whisper for the live pass, abortable through `stop`.
fn load_whisper(
    models: &Path,
    options: WhisperOptions,
    stop: &Arc<AtomicBool>,
) -> mr_ai::Result<WhisperTranscriber> {
    let mut whisper = WhisperTranscriber::load(&locate(models, &WHISPER_TURBO_Q5)?, options)?;
    whisper.set_abort_flag(Arc::clone(stop));
    Ok(whisper)
}

/// A transcriber loaded on its first use, so a tick with nothing new to transcribe (or right
/// after the LLM step freed it) does not bring the model back.
struct LazyTranscriber<'a, T> {
    slot: &'a mut Option<(LiveInfo, T)>,
    info: LiveInfo,
    load: &'a mut dyn FnMut() -> mr_ai::Result<T>,
}

impl<T: Transcriber> Transcriber for LazyTranscriber<'_, T> {
    fn transcribe(&mut self, pcm: &[f32], context: &str) -> mr_ai::Result<Vec<RawSegment>> {
        if self.slot.as_ref().is_none_or(|(i, _)| *i != self.info) {
            *self.slot = None;
            *self.slot = Some((self.info.clone(), (self.load)()?));
        }
        match self.slot.as_mut() {
            Some((_, t)) => t.transcribe(pcm, context),
            None => Err(AiError::Whisper("not loaded".into())),
        }
    }
}

/// Records whether the last call of a burst already unloaded the model.
struct Tracked<'a> {
    inner: &'a mut dyn ChatModel,
    calls: usize,
    last_unloads: bool,
}

impl<'a> Tracked<'a> {
    fn new(inner: &'a mut dyn ChatModel) -> Self {
        Self {
            inner,
            calls: 0,
            last_unloads: false,
        }
    }

    /// The model is still loaded after calls made through this.
    fn needs_unload(&self) -> bool {
        self.calls > 0 && !self.last_unloads
    }
}

impl ChatModel for Tracked<'_> {
    fn chat(&mut self, m: &[ChatMessage], schema: &Value, last: bool) -> mr_ai::Result<String> {
        self.calls += 1;
        self.last_unloads = last;
        self.inner.chat(m, schema, last)
    }

    fn model_name(&self) -> &str {
        self.inner.model_name()
    }
}

/// Proofreads up to [`MAX_PROOFREAD_BATCHES`] of the prefix's uncached lines. Returns the
/// proofread prefix, or `None` when lines are left for later ticks (the summary waits: its
/// text would change); the last call then unloads the model.
fn proofread_prefix(
    live: &LiveDir,
    glossary: &str,
    plan: &LlmPlan,
    model: &mut dyn ChatModel,
    should_stop: &dyn Fn() -> bool,
) -> mr_ai::Result<Option<Vec<Segment>>> {
    let path = live.proofread_path();
    let mut cache = ProofreadCache::load(&path);
    let name = model.model_name().to_owned();
    let done_now = pending_batches(&plan.prefix, glossary, &name, &cache) <= MAX_PROOFREAD_BATCHES;
    let limit = BatchLimit {
        should_stop,
        max_batches: MAX_PROOFREAD_BATCHES,
        unload_after: !done_now,
    };
    let result = correct_segments_cached(
        &plan.prefix,
        glossary,
        model,
        &mut cache,
        &limit,
        &mut |_, _| {},
    );
    cache.save(&path)?;
    let (fixed, _) = result?;
    Ok(done_now.then_some(fixed))
}

/// One tick of LLM work: up to [`MAX_PROOFREAD_BATCHES`] proofreading calls, then, once the
/// prefix is fully proofread, up to [`MAX_MAP_PARTS`] map summaries. The last call unloads
/// the model when it is known to be last.
fn run_llm(
    live: &LiveDir,
    settings: &Settings,
    plan: &LlmPlan,
    model: &mut dyn ChatModel,
    should_stop: &dyn Fn() -> bool,
) -> mr_ai::Result<()> {
    let segments = if settings.correct_transcript {
        let Some(fixed) = proofread_prefix(live, &settings.glossary, plan, model, should_stop)?
        else {
            return Ok(());
        };
        fixed
    } else {
        plan.prefix.clone()
    };
    if should_stop() {
        return Err(AiError::Cancelled);
    }
    let text = relabel_plain_text(&to_plain_text(&segments), &plan.opts.speakers);
    let mut cache = DirMapCache::new(live.map_dir());
    premap_closed_parts(
        &text,
        &plan.opts,
        model,
        &mut cache,
        should_stop,
        MAX_MAP_PARTS,
    )?;
    Ok(())
}

struct LlmPlan {
    prefix: Vec<Segment>,
    opts: SummaryOptions,
}

/// `segments` with the lines already in `cache` replaced by their proofread text; true if
/// every line was cached.
fn apply_cached_proofreading(
    segments: &[Segment],
    glossary: &str,
    model: &str,
    cache: &ProofreadCache,
) -> (Vec<Segment>, bool) {
    let mut all = true;
    let out = segments
        .iter()
        .map(
            |s| match cache.get(&ProofreadCache::key(s, glossary, model)) {
                Some(text) => Segment {
                    text: text.to_owned(),
                    ..s.clone()
                },
                None => {
                    all = false;
                    s.clone()
                }
            },
        )
        .collect();
    (out, all)
}

/// Closed map parts of a transcript prefix (all but the last part).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClosedParts {
    closed: usize,
    uncached: usize,
}

/// How many map parts of `text` are closed and how many of those `cache` lacks (keys as
/// the final summary computes them).
fn closed_parts(
    text: &str,
    opts: &SummaryOptions,
    model: &str,
    cache: &dyn MapCache,
) -> ClosedParts {
    let parts = split_into_parts(text, DEFAULT_PART_BUDGET_TOKENS);
    let closed = parts.len().saturating_sub(1);
    let schema = map_result_schema_with(opts);
    let uncached = parts[..closed]
        .iter()
        .enumerate()
        .filter(|(i, part)| {
            let msgs = map_messages_with(part, i + 1, opts);
            cache.get(&map_cache_key(model, &msgs, &schema)).is_none()
        })
        .count();
    ClosedParts { closed, uncached }
}

/// The LLM step runs when a closed map part is not summarised yet, or, at most every
/// [`LLM_INTERVAL`], when some stable line still needs proofreading.
fn llm_due(parts: ClosedParts, all_proofread: bool, since_last: Duration) -> bool {
    parts.uncached > 0 || (!all_proofread && since_last >= LLM_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mr_ai::ollama::ChatModel;
    use mr_core::prompt::ChatMessage;
    use serde_json::Value;

    fn seg(speaker: Speaker, start: u64, text: &str) -> Segment {
        Segment {
            speaker,
            start_ms: start,
            end_ms: start + 900,
            text: text.into(),
        }
    }

    /// Long enough for several map parts.
    fn long_text() -> String {
        (0..3_000)
            .map(|i| {
                format!(
                    "[00:{:02}:{:02}] Tôi: câu thứ {i} trong cuộc họp dài\n",
                    i / 60 % 60,
                    i % 60
                )
            })
            .collect()
    }

    struct Fake;

    impl ChatModel for Fake {
        fn chat(&mut self, _: &[ChatMessage], _: &Value, _: bool) -> mr_ai::Result<String> {
            Ok(r#"{"tom_tat":"ok"}"#.into())
        }
        fn model_name(&self) -> &str {
            "fake:1b"
        }
    }

    #[test]
    fn errors_skip_a_tick_unless_stopped_or_model_missing() {
        assert_eq!(after_error(&AiError::Cancelled), Flow::Exit);
        assert_eq!(after_error(&AiError::ModelMissing("x".into())), Flow::Exit);
        assert_eq!(after_error(&AiError::Llm("x".into())), Flow::Continue);
        let io = AiError::from(std::io::Error::other("disk"));
        assert_eq!(after_error(&io), Flow::Continue);
    }

    #[test]
    fn sleep_ends_early_when_stopped() {
        let stop = AtomicBool::new(false);
        assert!(sleep_unless_stopped(
            &stop,
            Duration::from_millis(20),
            Duration::from_millis(5)
        ));
        stop.store(true, Ordering::SeqCst);
        let t = Instant::now();
        assert!(!sleep_unless_stopped(
            &stop,
            Duration::from_secs(60),
            Duration::from_millis(5)
        ));
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn cached_proofreading_is_applied_without_the_model() {
        let segs = [
            seg(Speaker::Me, 0, "xin chao"),
            seg(Speaker::Others, 1_000, "ok"),
        ];
        let mut cache = ProofreadCache::default();
        let (out, all) = apply_cached_proofreading(&segs, "g", "m", &cache);
        assert_eq!(out, segs);
        assert!(!all);
        cache.insert(ProofreadCache::key(&segs[0], "g", "m"), "xin chào".into());
        let (out, all) = apply_cached_proofreading(&segs, "g", "m", &cache);
        assert_eq!(out[0].text, "xin chào");
        assert_eq!(out[1], segs[1]);
        assert!(!all);
        cache.insert(ProofreadCache::key(&segs[1], "g", "m"), "ok".into());
        assert!(apply_cached_proofreading(&segs, "g", "m", &cache).1);
        // another model's corrections do not count
        assert!(!apply_cached_proofreading(&segs, "g", "other", &cache).1);
    }

    #[test]
    fn closed_parts_become_cached_after_premap() {
        let d = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(d.path().join("map"));
        let opts = SummaryOptions::default();
        let text = long_text();
        let before = closed_parts(&text, &opts, "fake:1b", &cache);
        assert!(before.closed >= 1, "{before:?}");
        assert_eq!(before.uncached, before.closed);
        let calls = premap_closed_parts(&text, &opts, &mut Fake, &mut cache, &|| false, usize::MAX)
            .unwrap();
        assert_eq!(calls, before.closed);
        let after = closed_parts(&text, &opts, "fake:1b", &cache);
        assert_eq!(
            after,
            ClosedParts {
                closed: before.closed,
                uncached: 0
            }
        );
        // keys include the model name
        assert_eq!(
            closed_parts(&text, &opts, "other:1b", &cache).uncached,
            before.closed
        );
        let short = closed_parts("[00:00:01] Tôi: ngắn\n", &opts, "fake:1b", &cache);
        assert_eq!(
            short,
            ClosedParts {
                closed: 0,
                uncached: 0
            }
        );
    }

    /// Counts calls; answers like [`Fake`].
    struct Counting(usize);

    impl ChatModel for Counting {
        fn chat(&mut self, m: &[ChatMessage], s: &Value, l: bool) -> mr_ai::Result<String> {
            self.0 += 1;
            Fake.chat(m, s, l)
        }
        fn model_name(&self) -> &str {
            "fake:1b"
        }
    }

    #[test]
    fn final_summary_reuses_parts_premapped_while_recording() {
        let d = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(d.path().join("map"));
        let opts = SummaryOptions::default();
        let prefix = long_text();
        let premapped =
            premap_closed_parts(&prefix, &opts, &mut Fake, &mut cache, &|| false, usize::MAX)
                .unwrap();
        let full = format!("{prefix}{}", long_text());
        let parts = split_into_parts(&full, DEFAULT_PART_BUDGET_TOKENS).len();
        let mut model = Counting(0);
        mr_ai::summary::summarize_cached(
            &full,
            &opts,
            &mut model,
            Some(&mut cache),
            &mut |_, _| {},
        )
        .unwrap();
        // every part not premapped, plus the reduce
        assert_eq!(model.0, parts - premapped + 1);
    }

    #[test]
    fn llm_runs_for_a_new_closed_part_or_overdue_proofreading() {
        let p = |closed, uncached| ClosedParts { closed, uncached };
        let soon = Duration::from_secs(60);
        assert!(!llm_due(p(0, 0), true, LLM_INTERVAL), "nothing to do");
        assert!(!llm_due(p(2, 0), true, LLM_INTERVAL), "all done");
        assert!(
            llm_due(p(2, 1), true, soon),
            "a new closed part runs at once"
        );
        assert!(!llm_due(p(2, 0), false, soon), "proofreading alone waits");
        assert!(
            llm_due(p(0, 0), false, LLM_INTERVAL),
            "...for at most the interval"
        );
    }

    /// Counts loads; transcribes nothing.
    struct Silent;

    impl Transcriber for Silent {
        fn transcribe(&mut self, _: &[f32], _: &str) -> mr_ai::Result<Vec<RawSegment>> {
            Ok(Vec::new())
        }
    }

    fn info(glossary: &str) -> LiveInfo {
        LiveInfo::new("m", 5, Some("vi"), glossary)
    }

    #[test]
    fn whisper_is_loaded_only_when_a_chunk_needs_it() {
        let mut slot: Option<(LiveInfo, Silent)> = None;
        let mut loads = 0;
        let mut load = || {
            loads += 1;
            Ok(Silent)
        };
        let lazy = LazyTranscriber {
            slot: &mut slot,
            info: info("a"),
            load: &mut load,
        };
        drop(lazy); // a tick with nothing new
        assert!(slot.is_none());
        let mut lazy = LazyTranscriber {
            slot: &mut slot,
            info: info("a"),
            load: &mut load,
        };
        lazy.transcribe(&[], "").unwrap();
        lazy.transcribe(&[], "").unwrap();
        // a new glossary needs another model state
        let mut lazy = LazyTranscriber {
            slot: &mut slot,
            info: info("b"),
            load: &mut load,
        };
        lazy.transcribe(&[], "").unwrap();
        assert_eq!(loads, 2);
        assert_eq!(slot.map(|(i, _)| i), Some(info("b")));
    }

    /// Answers like [`Fake`] and records each call's `last_call`.
    #[derive(Default)]
    struct Recording(Vec<bool>);

    impl ChatModel for Recording {
        fn chat(&mut self, m: &[ChatMessage], s: &Value, last: bool) -> mr_ai::Result<String> {
            self.0.push(last);
            Fake.chat(m, s, last)
        }
        fn model_name(&self) -> &str {
            "fake:1b"
        }
    }

    fn tick_llm(segments: Vec<Segment>, correct: bool) -> (Vec<bool>, bool) {
        let d = tempfile::tempdir().unwrap();
        let live = LiveDir::open(d.path(), &info("")).unwrap();
        let settings = Settings {
            correct_transcript: correct,
            ..Settings::default()
        };
        let plan = LlmPlan {
            prefix: segments,
            opts: SummaryOptions::default(),
        };
        let mut model = Recording::default();
        let mut tracked = Tracked::new(&mut model);
        run_llm(&live, &settings, &plan, &mut tracked, &|| false).unwrap();
        let needs_unload = tracked.needs_unload();
        (model.0, needs_unload)
    }

    fn long_lines(n: u64) -> Vec<Segment> {
        (0..n)
            .map(|i| {
                seg(
                    Speaker::Me,
                    i * 1_000,
                    &format!("{i} {}", "chữ ".repeat(700)),
                )
            })
            .collect()
    }

    #[test]
    fn llm_tick_is_bounded_and_unloads_after_its_last_call() {
        // a backlog: six proofreading calls, the last one unloads, no summary yet
        let (calls, needs_unload) = tick_llm(long_lines(9), true);
        assert_eq!(calls.len(), MAX_PROOFREAD_BATCHES);
        assert_eq!(calls.last(), Some(&true));
        assert!(!needs_unload);
        // proofreading that finishes with nothing to summarise: unloaded afterwards
        let (calls, needs_unload) = tick_llm(long_lines(2), true);
        assert_eq!(calls, [false, false]);
        assert!(needs_unload);
        // many closed parts: two per tick, the second unloads
        let lines: Vec<Segment> = (0..3_000)
            .map(|i| {
                seg(
                    Speaker::Me,
                    i * 1_000,
                    &format!("câu thứ {i} trong cuộc họp dài"),
                )
            })
            .collect();
        let (calls, needs_unload) = tick_llm(lines, false);
        assert_eq!(calls, [false, true]);
        assert!(!needs_unload);
    }

    #[test]
    fn a_stopped_llm_tick_ends_cancelled() {
        let d = tempfile::tempdir().unwrap();
        let live = LiveDir::open(d.path(), &info("")).unwrap();
        let plan = LlmPlan {
            prefix: long_lines(3),
            opts: SummaryOptions::default(),
        };
        let mut model = Recording::default();
        let r = run_llm(&live, &Settings::default(), &plan, &mut model, &|| true);
        assert!(matches!(r, Err(AiError::Cancelled)), "{r:?}");
        assert!(model.0.is_empty());
    }

    #[test]
    fn worker_tracks_are_the_meeting_wavs() {
        let root = Path::new("/m");
        let id = MeetingId::parse("2026-12-01_090000_a").unwrap();
        assert_eq!(
            meeting_file(root, &id, FileKind::Mic),
            root.join(id.as_str()).join("mic.wav")
        );
        assert_eq!(
            meeting_file(root, &id, FileKind::System),
            root.join(id.as_str()).join("system.wav")
        );
    }
}
