//! Pure logic for MeeRe. No OS, audio or network dependencies,
//! so everything here is unit-testable and fast.

pub mod chunking;
pub mod clock;
pub mod dedup;
pub mod detection;
pub mod digest;
pub mod error;
pub mod hallucination;
pub mod job;
mod lenient;
pub mod live;
pub mod mapreduce;
pub mod meeting_id;
pub mod note;
pub mod prompt;
pub mod recap;
pub mod retention;
pub mod search;
pub mod srt;
pub mod storage_layout;
pub mod template;
pub mod text;
pub mod transcript;

pub use error::CoreError;
