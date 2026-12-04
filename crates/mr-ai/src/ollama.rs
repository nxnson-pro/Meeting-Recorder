//! Minimal Ollama client: HTTP/1.0 over a TCP socket to 127.0.0.1 only.
//!
//! No HTTP library on purpose: the address is fixed to loopback (no DNS, no proxy, no
//! redirects can send the transcript elsewhere), the response size is capped, and every
//! socket operation has a timeout. HTTP/1.0 makes the server close the connection after
//! one plain (non-chunked) response, so reading to EOF is enough.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use mr_core::mapreduce::MAX_LLM_OUTPUT_BYTES;
use mr_core::prompt::ChatMessage;
use serde_json::{json, Value};

use crate::{AiError, Result};

/// The only model the app sends meeting content to.
pub const DEFAULT_MODEL: &str = "qwen2.5:7b-instruct";
/// Models allowed in settings (the summary prompts are tuned for these).
/// Only Apache-2.0 sizes: qwen2.5 3B is under a research-only licence.
pub const ALLOWED_MODELS: &[&str] = &["qwen2.5:7b-instruct", "qwen2.5:14b-instruct"];
pub const DEFAULT_PORT: u16 = 11434;

/// Upper bound on the HTTP response we accept (JSON envelope around the model output).
const MAX_RESPONSE_BYTES: usize = MAX_LLM_OUTPUT_BYTES * 2 + 64 * 1024;

/// Sends chat requests to an LLM and returns the assistant text. A trait so the summary
/// logic is testable without a model.
pub trait ChatModel {
    /// `schema` constrains the output (Ollama structured output). `last_call` lets the
    /// implementation unload the model afterwards to free RAM.
    fn chat(&mut self, messages: &[ChatMessage], schema: &Value, last_call: bool) -> Result<String>;
    /// Model name recorded in meta.json.
    fn model_name(&self) -> &str;
}

#[derive(Debug, Clone)]
pub struct OllamaClient {
    port: u16,
    model: String,
    pub num_ctx: u32,
    pub num_predict: u32,
    pub connect_timeout: Duration,
    /// Per read; generation of a long summary on a laptop can take minutes.
    pub read_timeout: Duration,
}

impl OllamaClient {
    /// Errors if `model` is not in [`ALLOWED_MODELS`].
    pub fn new(model: &str, port: u16) -> Result<Self> {
        if !ALLOWED_MODELS.contains(&model) {
            return Err(AiError::Llm(format!("model not allowed: {model}")));
        }
        Ok(Self {
            port,
            model: model.to_owned(),
            num_ctx: 8192,
            num_predict: 2048,
            connect_timeout: Duration::from_secs(2),
            // One non-streamed call = one read; a 7B model on a CPU-only laptop can need
            // several minutes for prompt + 2k output tokens.
            read_timeout: Duration::from_secs(1800),
        })
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }

    /// True if the server answers and has the model pulled.
    pub fn is_ready(&self) -> Result<bool> {
        let body = match self.request("GET", "/api/tags", None, Duration::from_secs(5)) {
            Ok(b) => b,
            Err(AiError::LlmUnavailable(_)) => return Ok(false),
            Err(e) => return Err(e),
        };
        let v: Value = serde_json::from_slice(&body).map_err(|e| AiError::Llm(format!("bad /api/tags: {e}")))?;
        Ok(v["models"]
            .as_array()
            .is_some_and(|ms| ms.iter().any(|m| m["name"].as_str() == Some(self.model.as_str()))))
    }

    /// One HTTP/1.0 exchange; returns the body of a 200 response.
    fn request(&self, method: &str, path: &str, body: Option<&[u8]>, read_timeout: Duration) -> Result<Vec<u8>> {
        let mut stream = TcpStream::connect_timeout(&self.addr(), self.connect_timeout)
            .map_err(|e| AiError::LlmUnavailable(e.to_string()))?;
        stream.set_read_timeout(Some(read_timeout))?;
        stream.set_write_timeout(Some(Duration::from_secs(30)))?;
        let body = body.unwrap_or_default();
        let head = format!(
            "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(body)?;
        stream.flush()?;

        let mut raw = Vec::new();
        stream
            .take(MAX_RESPONSE_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| AiError::Llm(format!("reading response: {e}")))?;
        if raw.len() > MAX_RESPONSE_BYTES {
            return Err(AiError::Llm("response too large".into()));
        }
        parse_response(&raw)
    }
}

/// Splits an HTTP/1.x response; returns the body if the status is 200.
pub(crate) fn parse_response(raw: &[u8]) -> Result<Vec<u8>> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| AiError::Llm("malformed HTTP response".into()))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = raw[split + 4..].to_vec();
    let status_line = head.lines().next().unwrap_or_default();
    let status: u16 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    if head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked")) {
        return Err(AiError::Llm("unexpected chunked response".into()));
    }
    if status != 200 {
        // Ollama errors are {"error": "..."}; keep it short, never echo the request.
        let msg = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(|s| s.chars().take(200).collect::<String>()))
            .unwrap_or_default();
        return Err(AiError::Llm(format!("HTTP {status} {msg}")));
    }
    Ok(body)
}

impl ChatModel for OllamaClient {
    fn chat(&mut self, messages: &[ChatMessage], schema: &Value, last_call: bool) -> Result<String> {
        let request = json!({
            "model": self.model,
            "messages": messages,
            "stream": false,
            "format": schema,
            "keep_alive": if last_call { json!(0) } else { json!("5m") },
            "options": {
                "num_ctx": self.num_ctx,
                "num_predict": self.num_predict,
                "temperature": 0.2,
            }
        });
        let body = serde_json::to_vec(&request).map_err(|e| AiError::Llm(e.to_string()))?;
        let resp = self.request("POST", "/api/chat", Some(&body), self.read_timeout)?;
        let v: Value = serde_json::from_slice(&resp).map_err(|e| AiError::Llm(format!("bad /api/chat JSON: {e}")))?;
        v["message"]["content"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| AiError::Llm("no message content".into()))
    }

    fn model_name(&self) -> &str {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// One-shot fake server on a random loopback port; returns the port and a handle
    /// yielding the raw request it received.
    fn serve_once(response: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let mut req = Vec::new();
            // read headers + declared body
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                if let Some(p) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&req[..p]).to_string();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: ").map(|v| v.trim().parse().unwrap()))
                        .unwrap_or(0);
                    if req.len() >= p + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            s.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&req).to_string()
        });
        (port, h)
    }

    #[test]
    fn only_allowed_models() {
        assert!(OllamaClient::new("qwen2.5:7b-instruct", DEFAULT_PORT).is_ok());
        assert!(matches!(OllamaClient::new("evil/model", DEFAULT_PORT), Err(AiError::Llm(_))));
    }

    #[test]
    fn chat_sends_schema_and_returns_content() {
        let (port, h) = serve_once(
            "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"message\":{\"role\":\"assistant\",\"content\":\"{\\\"tom_tat\\\":\\\"ok\\\"}\"},\"done\":true}",
        );
        let mut c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        let msgs = mr_core::prompt::single_messages("[00:00:01] Tôi: xin chào");
        let out = c.chat(&msgs, &mr_core::prompt::map_result_schema(), true).unwrap();
        assert_eq!(out, "{\"tom_tat\":\"ok\"}");
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/chat HTTP/1.0\r\n"), "{req}");
        assert!(req.contains("\"format\":{"), "{req}");
        assert!(req.contains("\"keep_alive\":0"), "{req}");
        assert!(req.contains("\"stream\":false"), "{req}");
    }

    #[test]
    fn http_error_is_reported() {
        let (port, h) = serve_once("HTTP/1.0 404 Not Found\r\n\r\n{\"error\":\"model 'x' not found\"}");
        let mut c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        let err = c.chat(&[], &json!({}), false).unwrap_err();
        assert!(matches!(&err, AiError::Llm(m) if m.contains("404") && m.contains("not found")), "{err}");
        h.join().unwrap();
    }

    #[test]
    fn server_down_is_unavailable() {
        // bind then drop to get a port nothing listens on
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert!(!c.is_ready().unwrap());
        let mut c = c;
        assert!(matches!(c.chat(&[], &json!({}), false), Err(AiError::LlmUnavailable(_))));
    }

    #[test]
    fn is_ready_checks_model_is_pulled() {
        let (port, h) = serve_once("HTTP/1.0 200 OK\r\n\r\n{\"models\":[{\"name\":\"llama3:8b\"}]}");
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert!(!c.is_ready().unwrap());
        h.join().unwrap();
        let (port, h) = serve_once("HTTP/1.0 200 OK\r\n\r\n{\"models\":[{\"name\":\"qwen2.5:7b-instruct\"}]}");
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert!(c.is_ready().unwrap());
        h.join().unwrap();
    }

    #[test]
    fn chunked_and_malformed_responses_are_rejected() {
        assert!(parse_response(b"garbage").is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n").is_err());
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\n\r\nbody").unwrap(), b"body");
    }
}
