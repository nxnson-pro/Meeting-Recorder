//! Crate-wide error type.
//!
//! Error messages never quote user or LLM content (transcripts, paths,
//! model output) so they are safe to log.

use thiserror::Error;

/// Errors produced by `mr-core`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// A configuration value is invalid (e.g. overlap >= chunk size).
    #[error("invalid configuration: {0}")]
    InvalidConfig(&'static str),
    /// The LLM returned something that is not a valid `MapResult`.
    #[error("invalid LLM output: {0}")]
    InvalidLlmOutput(String),
    /// A relative path is unsafe; the payload names the violated rule.
    #[error("unsafe path: {0}")]
    UnsafePath(&'static str),
    /// Persisted metadata failed validation; the payload names the rule.
    #[error("invalid metadata: {0}")]
    InvalidMeta(&'static str),
    /// Input exceeded a size limit (bytes).
    #[error("input too large (limit {limit} bytes)")]
    TooLarge { limit: usize },
    /// The wall clock moved in a suspicious way; destructive work refused.
    #[error("clock anomaly: {0}")]
    ClockAnomaly(&'static str),
    /// JSON (de)serialisation failed. Only the category and position are
    /// kept, never the offending content.
    #[error("json {category} error at line {line} column {column}")]
    Json {
        category: &'static str,
        line: usize,
        column: usize,
    },
}

/// Content-free summary of a serde_json error: category and position only.
pub fn json_error_summary(e: &serde_json::Error) -> String {
    format!(
        "{} error at line {} column {}",
        category(e),
        e.line(),
        e.column()
    )
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        CoreError::Json {
            category: category(&e),
            line: e.line(),
            column: e.column(),
        }
    }
}

fn category(e: &serde_json::Error) -> &'static str {
    use serde_json::error::Category;
    match e.classify() {
        Category::Io => "io",
        Category::Syntax => "syntax",
        Category::Data => "data",
        Category::Eof => "eof",
    }
}

/// Convenience result alias.
pub type Result<T> = std::result::Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_error_does_not_echo_content() {
        let e = serde_json::from_str::<Vec<u32>>("[\"bí mật nội bộ\"]").err();
        let e = e.map(CoreError::from);
        let msg = e.as_ref().map(ToString::to_string).unwrap_or_default();
        assert!(!msg.contains("bí mật"), "{msg}");
        assert!(matches!(
            e,
            Some(CoreError::Json {
                category: "data",
                line: 1,
                ..
            })
        ));
    }

    #[test]
    fn summary_has_category_and_position() {
        let e = serde_json::from_str::<Vec<u32>>("[1,").err();
        let s = e.as_ref().map(json_error_summary).unwrap_or_default();
        assert_eq!(s, "eof error at line 1 column 3");
        let e = serde_json::from_str::<u32>("x").err();
        assert!(e
            .as_ref()
            .map(json_error_summary)
            .unwrap_or_default()
            .starts_with("syntax error"));
    }
}
