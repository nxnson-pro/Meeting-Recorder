//! whisper.cpp through `whisper-rs`: transcription and Silero VAD.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mr_core::clock::Millis;
use mr_core::text::without_control_chars;
use mr_core::transcript::RawSegment;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    WhisperVadContext, WhisperVadContextParams, WhisperVadParams,
};

use crate::{AiError, Result, Transcriber, VoiceDetector};

/// Options for [`WhisperTranscriber`].
#[derive(Debug, Clone)]
pub struct WhisperOptions {
    /// ISO code ("vi", "en") or None for auto-detect per chunk. "vi" handles mixed
    /// Vietnamese/English well; auto may flip a whole chunk to the wrong language.
    pub language: Option<String>,
    /// Domain terms to bias recognition (names, products, acronyms), from the user's glossary.
    pub initial_prompt: String,
    pub threads: i32,
    /// Beam search width; 1 = greedy (fastest). 5 is clearly more accurate on Vietnamese
    /// diacritics at roughly 1.5–2× the time.
    pub beam_size: i32,
}

/// whisper's prompt window is ~224 tokens; keep glossary + context well inside it.
pub const MAX_GLOSSARY_CHARS: usize = 400;

impl Default for WhisperOptions {
    fn default() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        Self {
            language: Some("vi".into()),
            initial_prompt: String::new(),
            threads: cores.min(8) as i32,
            beam_size: 5,
        }
    }
}

impl WhisperOptions {
    /// For transcribing while recording: fewer threads so audio capture and the rest of the
    /// machine stay responsive. Output settings are the batch ones (results stay reusable).
    pub fn live() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        Self {
            threads: live_threads(cores),
            ..Self::default()
        }
    }
}

fn live_threads(cores: usize) -> i32 {
    (cores / 4).clamp(2, 4) as i32
}

/// Holds the loaded model (≈1 GB RAM for turbo-q5). Drop it before running the LLM.
pub struct WhisperTranscriber {
    // `state` borrows nothing from `ctx` at the type level, but must not outlive it: keep order.
    state: WhisperState,
    _ctx: WhisperContext,
    options: WhisperOptions,
    abort: Option<Arc<AtomicBool>>,
}

impl WhisperTranscriber {
    pub fn load(model: &Path, options: WhisperOptions) -> Result<Self> {
        let mut params = WhisperContextParameters::default();
        params.use_gpu(true).flash_attn(true);
        let ctx = WhisperContext::new_with_params(model, params)
            .map_err(|e| AiError::Whisper(e.to_string()))?;
        let state = ctx
            .create_state()
            .map_err(|e| AiError::Whisper(e.to_string()))?;
        Ok(Self {
            state,
            _ctx: ctx,
            options,
            abort: None,
        })
    }

    /// While `flag` is set, transcription stops as soon as whisper checks it (between
    /// compute steps) and returns [`AiError::Cancelled`]. The caller resets it.
    pub fn set_abort_flag(&mut self, flag: Arc<AtomicBool>) {
        self.abort = Some(flag);
    }

    fn aborted(&self) -> bool {
        self.abort
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
    }
}

/// whisper.cpp abort callback; `data` is the `AtomicBool` of [`WhisperTranscriber::abort`].
unsafe extern "C" fn abort_requested(data: *mut c_void) -> bool {
    // SAFETY: set in `transcribe` to an `Arc<AtomicBool>` that outlives the `full` call.
    unsafe { (*(data as *const AtomicBool)).load(Ordering::Relaxed) }
}

impl Transcriber for WhisperTranscriber {
    fn transcribe(&mut self, pcm_16k: &[f32], context: &str) -> Result<Vec<RawSegment>> {
        if self.aborted() {
            return Err(AiError::Cancelled);
        }
        let strategy = if self.options.beam_size > 1 {
            SamplingStrategy::BeamSearch {
                beam_size: self.options.beam_size,
                patience: -1.0,
            }
        } else {
            SamplingStrategy::Greedy { best_of: 1 }
        };
        let mut params = FullParams::new(strategy);
        params.set_n_threads(self.options.threads);
        params.set_language(self.options.language.as_deref());
        params.set_translate(false);
        params.set_no_context(true); // no carry-over between chunks: fewer repetition loops
        params.set_temperature(0.0);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        let prompt = build_prompt(&self.options.initial_prompt, context);
        if !prompt.is_empty() {
            params.set_initial_prompt(&prompt);
        }
        if let Some(flag) = &self.abort {
            // SAFETY: the callback only reads the flag, which `self.abort` keeps alive while
            // `full` runs. (whisper-rs' `set_abort_callback_safe` casts its boxed closure to
            // the wrong type, so it is not used.)
            unsafe {
                params.set_abort_callback(Some(abort_requested));
                params.set_abort_callback_user_data(Arc::as_ptr(flag) as *mut c_void);
            }
        }
        let result = self.state.full(params, pcm_16k);
        if self.aborted() {
            return Err(AiError::Cancelled);
        }
        result.map_err(|e| AiError::Whisper(e.to_string()))?;

        let mut out = Vec::new();
        for segment in self.state.as_iter() {
            let text = segment
                .to_str_lossy()
                .map_err(|e| AiError::Whisper(e.to_string()))?;
            // whisper timestamps are centiseconds
            let start = centis_to_ms(segment.start_timestamp());
            let end = centis_to_ms(segment.end_timestamp()).max(start);
            out.push(RawSegment {
                start_ms: start,
                end_ms: end,
                text: text.trim().to_owned(),
            });
        }
        Ok(out)
    }
}

/// Silero VAD from whisper.cpp.
pub struct SileroVad {
    ctx: WhisperVadContext,
}

impl SileroVad {
    /// `threads` as for whisper ([`WhisperOptions::threads`]); more than 4 does not help the
    /// small VAD model.
    pub fn load(model: &Path, threads: i32) -> Result<Self> {
        let path = model
            .to_str()
            .ok_or_else(|| AiError::Vad("model path is not UTF-8".into()))?;
        let mut params = WhisperVadContextParams::new();
        params.set_n_threads(vad_threads(threads));
        let ctx = WhisperVadContext::new(path, params).map_err(|e| AiError::Vad(e.to_string()))?;
        Ok(Self { ctx })
    }
}

impl VoiceDetector for SileroVad {
    fn voiced_regions(&mut self, pcm_16k: &[f32]) -> Result<Vec<(Millis, Millis)>> {
        if pcm_16k.is_empty() {
            return Ok(Vec::new());
        }
        let mut params = WhisperVadParams::new();
        params.set_threshold(0.5);
        params.set_min_speech_duration(250);
        params.set_min_silence_duration(300);
        params.set_speech_pad(100);
        let segments = self
            .ctx
            .segments_from_samples(params, pcm_16k)
            .map_err(|e| AiError::Vad(e.to_string()))?;
        let total_ms = (pcm_16k.len() / crate::SAMPLES_PER_MS) as Millis;
        let mut out: Vec<(Millis, Millis)> = Vec::new();
        for i in 0..segments.num_segments() {
            let Some(s) = segments.get_segment(i) else {
                continue;
            };
            // VAD timestamps are centiseconds (f32)
            let start = ((s.start.max(0.0)) * 10.0).round() as Millis;
            let end = ((s.end.max(0.0)) * 10.0).round() as Millis;
            let (start, end) = (start.min(total_ms), end.min(total_ms));
            if end > start {
                out.push((start, end));
            }
        }
        out.sort_unstable();
        Ok(out)
    }
}

fn vad_threads(threads: i32) -> i32 {
    threads.clamp(1, 4)
}

/// Glossary first (capped), then the preceding speech. whisper reads the prompt as text
/// that came before the audio, so it continues in the same spelling and style. Control
/// characters (NUL included) are dropped: the prompt goes to C as a string.
pub fn build_prompt(glossary: &str, context: &str) -> String {
    let glossary = without_control_chars(glossary);
    let glossary: String = glossary.chars().take(MAX_GLOSSARY_CHARS).collect();
    let context = without_control_chars(context);
    let context = crate::tail_words(&context, crate::CONTEXT_CHARS);
    match (glossary.is_empty(), context.is_empty()) {
        (true, _) => context.to_owned(),
        (false, true) => glossary,
        (false, false) => format!("{glossary}. {context}"),
    }
}

fn centis_to_ms(t: i64) -> Millis {
    Millis::try_from(t.max(0)).unwrap_or(0).saturating_mul(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_options_leave_cores_for_the_recorder() {
        let live = WhisperOptions::live();
        let batch = WhisperOptions::default();
        assert!((2..=4).contains(&live.threads), "{}", live.threads);
        assert!(live.threads <= batch.threads.max(2));
        // same output as batch: only speed settings differ
        assert_eq!(live.beam_size, batch.beam_size);
        assert_eq!(live.language, batch.language);
        assert_eq!(live_threads(1), 2);
        assert_eq!(live_threads(10), 2);
        assert_eq!(live_threads(12), 3);
        assert_eq!(live_threads(32), 4);
    }

    #[test]
    fn prompt_combines_glossary_and_context() {
        assert_eq!(build_prompt("", ""), "");
        assert_eq!(build_prompt("anh Minh,\n chị Lan", ""), "anh Minh, chị Lan");
        assert_eq!(build_prompt("", "vừa nói xong"), "vừa nói xong");
        assert_eq!(
            build_prompt("Kubernetes", "deploy thứ sáu"),
            "Kubernetes. deploy thứ sáu"
        );
        let long = "từ ".repeat(500);
        assert!(build_prompt(&long, "").chars().count() <= MAX_GLOSSARY_CHARS);
    }

    #[test]
    fn prompt_has_no_control_chars() {
        let p = build_prompt("Kube\0rnetes\x1b", "nói\0 xong\r\n");
        assert_eq!(p, "Kube rnetes. nói xong");
        assert!(std::ffi::CString::new(build_prompt("\0", "\0a")).is_ok());
    }

    #[test]
    fn vad_threads_follow_whisper_but_stay_small() {
        assert_eq!(
            vad_threads(WhisperOptions::live().threads),
            WhisperOptions::live().threads
        );
        assert_eq!(vad_threads(8), 4);
        assert_eq!(vad_threads(0), 1);
    }
}
