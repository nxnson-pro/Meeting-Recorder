//! Minimal Ollama client: HTTP/1.0 over a TCP socket to 127.0.0.1 only.
//!
//! No HTTP library on purpose: the address is fixed to loopback (no DNS, no proxy, no
//! redirects can send the transcript elsewhere), the response size is capped, and every
//! socket operation has a timeout. HTTP/1.0 makes the server close the connection after
//! one plain (non-chunked) response, so reading to EOF is enough.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use mr_core::mapreduce::MAX_LLM_OUTPUT_BYTES;
use mr_core::prompt::ChatMessage;
use serde_json::{json, Value};

use crate::{AiError, Result};

/// Model used until the user picks another one (prompts were tuned on it).
pub const DEFAULT_MODEL: &str = "qwen2.5:7b-instruct";
pub const DEFAULT_PORT: u16 = 11434;

/// A free model the settings page offers, with what the user needs to choose.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmChoice {
    pub name: &'static str,
    pub size_gb: f32,
    /// RAM the Mac should have for the model to run comfortably next to other apps.
    pub min_ram_gb: u32,
    pub license: &'static str,
    pub note: &'static str,
}

/// Open-weight models that handle Vietnamese well, all free to use. Licences that allow
/// research only (e.g. qwen2.5 3B) are left out on purpose.
pub const LLM_CATALOG: &[LlmChoice] = &[
    LlmChoice {
        name: "qwen2.5:7b-instruct",
        size_gb: 4.7,
        min_ram_gb: 16,
        license: "Apache 2.0",
        note: "Mặc định. Tiếng Việt tốt, cân bằng tốc độ và chất lượng.",
    },
    LlmChoice {
        name: "qwen3:8b",
        size_gb: 5.2,
        min_ram_gb: 16,
        license: "Apache 2.0",
        note: "Thế hệ mới hơn, hiểu ngữ cảnh tốt hơn, tốc độ tương đương.",
    },
    LlmChoice {
        name: "qwen2.5:14b-instruct",
        size_gb: 9.0,
        min_ram_gb: 32,
        license: "Apache 2.0",
        note: "Chính xác hơn, chậm khoảng 2 lần.",
    },
    LlmChoice {
        name: "qwen3:14b",
        size_gb: 9.3,
        min_ram_gb: 32,
        license: "Apache 2.0",
        note: "Chất lượng cao nhất trong danh sách, chậm khoảng 2 lần.",
    },
    LlmChoice {
        name: "gemma3:12b",
        size_gb: 8.1,
        min_ram_gb: 24,
        license: "Gemma Terms of Use",
        note: "Của Google, đa ngôn ngữ tốt. Miễn phí, có điều khoản sử dụng riêng.",
    },
    LlmChoice {
        name: "qwen3:4b",
        size_gb: 2.5,
        min_ram_gb: 8,
        license: "Apache 2.0",
        note: "Nhẹ, cho máy 8 GB RAM. Biên bản sơ sài hơn.",
    },
    LlmChoice {
        name: "gemma3:4b",
        size_gb: 3.3,
        min_ram_gb: 8,
        license: "Gemma Terms of Use",
        note: "Nhẹ, cho máy 8 GB RAM. Miễn phí, có điều khoản sử dụng riêng.",
    },
];

/// Ollama "cloud" models (`gpt-oss:120b-cloud`, `…:cloud`) run on Ollama's servers: the
/// transcript would leave the machine, so they are never accepted.
pub fn is_cloud_model(name: &str) -> bool {
    let tag = name.rsplit_once(':').map(|(_, t)| t).unwrap_or("");
    tag == "cloud" || tag.ends_with("-cloud") || name.ends_with("-cloud")
}

/// Ollama model names: `name[:tag]`, optionally `namespace/name`. Nothing that could be a
/// path, URL or JSON break-out, and no cloud model.
pub fn valid_model_name(name: &str) -> bool {
    let mut chars = name.chars();
    !is_cloud_model(name)
        && name.len() <= 100
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | ':' | '/')
        })
        && !name.contains("..")
        && !name.contains("//")
        && name.matches(':').count() <= 1
}

/// `llama3.1` and `llama3.1:latest` are the same model in Ollama.
fn same_model(a: &str, b: &str) -> bool {
    let full = |n: &str| {
        if n.contains(':') {
            n.to_owned()
        } else {
            format!("{n}:latest")
        }
    };
    full(a) == full(b)
}

/// Upper bound on the HTTP response we accept (JSON envelope around the model output).
const MAX_RESPONSE_BYTES: usize = MAX_LLM_OUTPUT_BYTES * 2 + 64 * 1024;

/// Sends chat requests to an LLM and returns the assistant text. A trait so the summary
/// logic is testable without a model.
pub trait ChatModel {
    /// `schema` constrains the output (Ollama structured output). `last_call` lets the
    /// implementation unload the model afterwards to free RAM.
    fn chat(&mut self, messages: &[ChatMessage], schema: &Value, last_call: bool)
        -> Result<String>;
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
    /// Errors if `model` is not a well-formed Ollama model name.
    pub fn new(model: &str, port: u16) -> Result<Self> {
        if !valid_model_name(model) {
            return Err(AiError::Llm(format!("invalid model name: {model}")));
        }
        Ok(Self {
            port,
            model: model.to_owned(),
            // 5k transcript tokens + ~1.2k prompt + output, with room to spare.
            num_ctx: 10_240,
            // The note with its topic-by-topic details needs ~2–3k tokens.
            num_predict: 3584,
            connect_timeout: Duration::from_secs(2),
            // One non-streamed call = one read; a 7B model on a CPU-only laptop can need
            // several minutes for prompt + 3k output tokens.
            read_timeout: Duration::from_secs(1800),
        })
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }

    /// True if the server answers and has the model pulled.
    pub fn is_ready(&self) -> Result<bool> {
        match self.installed_models() {
            Ok(models) => Ok(models.iter().any(|m| same_model(m, &self.model))),
            Err(AiError::LlmUnavailable(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Fails unless the model runs on this machine. Ollama can proxy a model to a remote host
    /// (cloud models, `remote_host` in its manifest) whatever its name: the transcript would
    /// leave the machine. Checked before any meeting content is sent; fails closed.
    pub fn ensure_local_model(&self) -> Result<()> {
        let body = serde_json::to_vec(&json!({ "model": self.model }))
            .map_err(|e| AiError::Llm(e.to_string()))?;
        let resp = self.request("POST", "/api/show", Some(&body), Duration::from_secs(10))?;
        let v: Value = serde_json::from_slice(&resp)
            .map_err(|e| AiError::Llm(format!("bad /api/show: {e}")))?;
        let remote = !v["remote_host"].is_null() || !v["remote_model"].is_null();
        let local_weights = v["details"]["format"]
            .as_str()
            .is_some_and(|f| !f.is_empty());
        if remote || !local_weights {
            return Err(AiError::Llm(format!(
                "{} không chạy trên máy (model cloud/remote), không dùng được",
                self.model
            )));
        }
        Ok(())
    }

    /// True if an Ollama server answers on the port (whatever models it has).
    pub fn server_up(&self) -> bool {
        self.installed_models().is_ok()
    }

    /// Names of the models already pulled. `LlmUnavailable` if the server is not running.
    pub fn installed_models(&self) -> Result<Vec<String>> {
        let body = self.request("GET", "/api/tags", None, Duration::from_secs(5))?;
        let v: Value = serde_json::from_slice(&body)
            .map_err(|e| AiError::Llm(format!("bad /api/tags: {e}")))?;
        Ok(v["models"]
            .as_array()
            .map(|ms| {
                ms.iter()
                    // a model proxied to a remote host would send the transcript off the machine
                    .filter(|m| m["remote_host"].is_null() && m["remote_model"].is_null())
                    .filter_map(|m| m["name"].as_str())
                    .filter(|n| valid_model_name(n))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Unloads this client's model from memory now (`keep_alive: 0` without a prompt), for
    /// when the last call of a burst could not say so itself.
    pub fn unload(&self) -> Result<()> {
        let body = serde_json::to_vec(&json!({ "model": self.model, "keep_alive": 0 }))
            .map_err(|e| AiError::Llm(e.to_string()))?;
        self.request(
            "POST",
            "/api/generate",
            Some(&body),
            Duration::from_secs(30),
        )?;
        Ok(())
    }

    /// Removes this client's model from the local server (`DELETE /api/delete`), freeing its
    /// disk space. Ollama answers 404 if it is not installed.
    pub fn delete(&self) -> Result<()> {
        let body = serde_json::to_vec(&json!({ "model": self.model }))
            .map_err(|e| AiError::Llm(e.to_string()))?;
        self.request(
            "DELETE",
            "/api/delete",
            Some(&body),
            Duration::from_secs(30),
        )?;
        Ok(())
    }

    /// Downloads this client's model through the local server (`/api/pull`), reporting
    /// (bytes done, total) of the layer being downloaded. Ollama streams one JSON object per
    /// line; with HTTP/1.0 the body is plain and ends when the server closes the connection.
    pub fn pull(&self, progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
        let mut stream = TcpStream::connect_timeout(&self.addr(), self.connect_timeout)
            .map_err(|e| AiError::LlmUnavailable(e.to_string()))?;
        // Long pauses happen while a layer is verified; a dead server still ends the pull.
        stream.set_read_timeout(Some(Duration::from_secs(600)))?;
        stream.set_write_timeout(Some(Duration::from_secs(30)))?;
        let body = serde_json::to_vec(&json!({ "model": self.model, "stream": true }))
            .map_err(|e| AiError::Llm(e.to_string()))?;
        let head = format!(
            "POST /api/pull HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&body)?;
        stream.flush()?;

        let mut reader = BufReader::new(stream.take(MAX_PULL_STREAM_BYTES));
        let mut line = String::new();
        read_capped_line(&mut reader, &mut line)?;
        let status: u16 = line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        loop {
            line.clear();
            if read_capped_line(&mut reader, &mut line)? == 0 {
                return Err(AiError::Llm("malformed HTTP response".into()));
            }
            if line == "\r\n" || line == "\n" {
                break; // end of headers
            }
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                return Err(AiError::Llm("unexpected chunked response".into()));
            }
        }
        let mut done = false;
        loop {
            line.clear();
            if read_capped_line(&mut reader, &mut line)? == 0 {
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            if let Some(err) = v["error"].as_str() {
                return Err(AiError::Llm(err.chars().take(200).collect()));
            }
            if let (Some(c), Some(t)) = (v["completed"].as_u64(), v["total"].as_u64()) {
                progress(c, t);
            }
            if v["status"].as_str() == Some("success") {
                done = true;
            }
        }
        if status != 200 {
            return Err(AiError::Llm(format!("HTTP {status}")));
        }
        if done {
            Ok(())
        } else {
            Err(AiError::Llm("pull ended before success".into()))
        }
    }

    /// One HTTP/1.0 exchange; returns the body of a 200 response.
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        read_timeout: Duration,
    ) -> Result<Vec<u8>> {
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

/// Progress lines of a pull (each ~100 bytes) for a multi-GB model stay far below this.
const MAX_PULL_STREAM_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PULL_LINE_BYTES: u64 = 64 * 1024;

/// `read_line` that refuses a line longer than [`MAX_PULL_LINE_BYTES`].
fn read_capped_line(reader: &mut impl BufRead, line: &mut String) -> Result<usize> {
    let n = reader
        .take(MAX_PULL_LINE_BYTES)
        .read_line(line)
        .map_err(|e| AiError::Llm(format!("reading response: {e}")))?;
    if n as u64 == MAX_PULL_LINE_BYTES && !line.ends_with('\n') {
        return Err(AiError::Llm("response line too long".into()));
    }
    Ok(n)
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
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:")
            && l.to_ascii_lowercase().contains("chunked")
    }) {
        return Err(AiError::Llm("unexpected chunked response".into()));
    }
    if status != 200 {
        // Ollama errors are {"error": "..."}; keep it short, never echo the request.
        let msg = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| {
                v["error"]
                    .as_str()
                    .map(|s| s.chars().take(200).collect::<String>())
            })
            .unwrap_or_default();
        return Err(AiError::Llm(format!("HTTP {status} {msg}")));
    }
    Ok(body)
}

impl ChatModel for OllamaClient {
    fn chat(
        &mut self,
        messages: &[ChatMessage],
        schema: &Value,
        last_call: bool,
    ) -> Result<String> {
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
        let mut request = request;
        if self.model.starts_with("qwen3") {
            // Qwen3 "thinks" aloud first unless told not to; the JSON schema leaves no room.
            request["think"] = json!(false);
        }
        let body = serde_json::to_vec(&request).map_err(|e| AiError::Llm(e.to_string()))?;
        let resp = self.request("POST", "/api/chat", Some(&body), self.read_timeout)?;
        let v: Value = serde_json::from_slice(&resp)
            .map_err(|e| AiError::Llm(format!("bad /api/chat JSON: {e}")))?;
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
                        .find_map(|l| {
                            l.strip_prefix("Content-Length: ")
                                .map(|v| v.trim().parse().unwrap())
                        })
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
    fn model_names_are_validated() {
        for ok in [
            "qwen2.5:7b-instruct",
            "qwen3:8b",
            "gemma3:12b",
            "llama3.1",
            "library/qwen3:14b",
            "hf.co/user/model:q4_k_m",
        ] {
            assert!(valid_model_name(ok), "{ok}");
        }
        for bad in [
            "gpt-oss:120b-cloud",
            "qwen3-coder:480b-cloud",
            "kimi:cloud",
            "x-cloud",
            "",
            "Qwen3",
            "../etc",
            "a b",
            "x\"y",
            "a:b:c",
            "http://x",
            "-rm",
            &"a".repeat(101),
        ] {
            assert!(!valid_model_name(bad), "{bad}");
        }
        assert!(matches!(
            OllamaClient::new("bad name", DEFAULT_PORT),
            Err(AiError::Llm(_))
        ));
        for m in LLM_CATALOG {
            assert!(valid_model_name(m.name), "{}", m.name);
        }
        assert_eq!(LLM_CATALOG[0].name, DEFAULT_MODEL);
    }

    #[test]
    fn remote_models_are_not_listed() {
        let (port, h) = serve_once(
            "HTTP/1.0 200 OK\r\n\r\n{\"models\":[{\"name\":\"qwen3:8b\"},{\"name\":\"gpt-oss:20b\",\"remote_host\":\"https://ollama.com:443\",\"remote_model\":\"gpt-oss:20b\"},{\"name\":\"deepseek:671b-cloud\"}]}",
        );
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert_eq!(c.installed_models().unwrap(), vec!["qwen3:8b".to_owned()]);
        h.join().unwrap();
    }

    #[test]
    fn remote_model_is_refused_before_chat() {
        let (port, h) = serve_once("HTTP/1.0 200 OK\r\n\r\n{\"remote_host\":\"https://ollama.com:443\",\"remote_model\":\"gpt-oss:20b\",\"details\":{}}");
        assert!(OllamaClient::new("mymodel:latest", port)
            .unwrap()
            .ensure_local_model()
            .is_err());
        h.join().unwrap();
        let (port, h) = serve_once(
            "HTTP/1.0 200 OK\r\n\r\n{\"details\":{\"format\":\"gguf\",\"family\":\"qwen2\"}}",
        );
        OllamaClient::new(DEFAULT_MODEL, port)
            .unwrap()
            .ensure_local_model()
            .unwrap();
        h.join().unwrap();
    }

    #[test]
    fn latest_tag_is_implicit() {
        assert!(same_model("llama3.1", "llama3.1:latest"));
        assert!(!same_model("qwen3:8b", "qwen3:14b"));
    }

    #[test]
    fn pull_reports_progress_and_success() {
        let (port, h) = serve_once(
            "HTTP/1.0 200 OK\r\nContent-Type: application/x-ndjson\r\n\r\n{\"status\":\"pulling manifest\"}\n{\"status\":\"pulling ab\",\"total\":100,\"completed\":40}\n{\"status\":\"pulling ab\",\"total\":100,\"completed\":100}\n{\"status\":\"success\"}\n",
        );
        let c = OllamaClient::new("qwen3:8b", port).unwrap();
        let mut seen = Vec::new();
        c.pull(&mut |d, t| seen.push((d, t))).unwrap();
        assert_eq!(seen, vec![(40, 100), (100, 100)]);
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/pull HTTP/1.0\r\n"), "{req}");
        assert!(req.contains("\"model\":\"qwen3:8b\""), "{req}");
    }

    #[test]
    fn unload_asks_to_keep_the_model_zero_seconds() {
        let (port, h) = serve_once("HTTP/1.0 200 OK\r\n\r\n{\"done\":true}");
        OllamaClient::new("gemma3:4b", port)
            .unwrap()
            .unload()
            .unwrap();
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/generate HTTP/1.0\r\n"), "{req}");
        assert!(req.contains("\"model\":\"gemma3:4b\""), "{req}");
        assert!(req.contains("\"keep_alive\":0"), "{req}");
        assert!(!req.contains("\"prompt\""), "{req}");
    }

    #[test]
    fn delete_sends_model_name() {
        let (port, h) = serve_once("HTTP/1.0 200 OK\r\n\r\n");
        OllamaClient::new("gemma3:4b", port)
            .unwrap()
            .delete()
            .unwrap();
        let req = h.join().unwrap();
        assert!(req.starts_with("DELETE /api/delete HTTP/1.0\r\n"), "{req}");
        assert!(req.contains("\"model\":\"gemma3:4b\""), "{req}");
        let (port, h) = serve_once("HTTP/1.0 404 Not Found\r\n\r\n{\"error\":\"model not found\"}");
        assert!(OllamaClient::new("gemma3:4b", port)
            .unwrap()
            .delete()
            .is_err());
        h.join().unwrap();
    }

    #[test]
    fn pull_error_is_reported() {
        let (port, h) = serve_once("HTTP/1.0 200 OK\r\n\r\n{\"status\":\"pulling manifest\"}\n{\"error\":\"pull model manifest: file does not exist\"}\n");
        let c = OllamaClient::new("nope:1b", port).unwrap();
        let err = c.pull(&mut |_, _| {}).unwrap_err();
        assert!(
            matches!(&err, AiError::Llm(m) if m.contains("does not exist")),
            "{err}"
        );
        h.join().unwrap();
    }

    #[test]
    fn qwen3_is_asked_not_to_think() {
        let ok = "HTTP/1.0 200 OK\r\n\r\n{\"message\":{\"content\":\"{}\"}}";
        let (port, h) = serve_once(ok);
        OllamaClient::new("qwen3:8b", port)
            .unwrap()
            .chat(&[], &json!({}), false)
            .unwrap();
        assert!(h.join().unwrap().contains("\"think\":false"));
        let (port, h) = serve_once(ok);
        OllamaClient::new("gemma3:4b", port)
            .unwrap()
            .chat(&[], &json!({}), false)
            .unwrap();
        assert!(!h.join().unwrap().contains("\"think\""));
    }

    #[test]
    fn chat_sends_schema_and_returns_content() {
        let (port, h) = serve_once(
            "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"message\":{\"role\":\"assistant\",\"content\":\"{\\\"tom_tat\\\":\\\"ok\\\"}\"},\"done\":true}",
        );
        let mut c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        let msgs = mr_core::prompt::single_messages("[00:00:01] Tôi: xin chào");
        let out = c
            .chat(&msgs, &mr_core::prompt::map_result_schema(), true)
            .unwrap();
        assert_eq!(out, "{\"tom_tat\":\"ok\"}");
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/chat HTTP/1.0\r\n"), "{req}");
        assert!(req.contains("\"format\":{"), "{req}");
        assert!(req.contains("\"keep_alive\":0"), "{req}");
        assert!(req.contains("\"stream\":false"), "{req}");
    }

    #[test]
    fn http_error_is_reported() {
        let (port, h) =
            serve_once("HTTP/1.0 404 Not Found\r\n\r\n{\"error\":\"model 'x' not found\"}");
        let mut c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        let err = c.chat(&[], &json!({}), false).unwrap_err();
        assert!(
            matches!(&err, AiError::Llm(m) if m.contains("404") && m.contains("not found")),
            "{err}"
        );
        h.join().unwrap();
    }

    #[test]
    fn server_down_is_unavailable() {
        // bind then drop to get a port nothing listens on
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert!(!c.is_ready().unwrap());
        let mut c = c;
        assert!(matches!(
            c.chat(&[], &json!({}), false),
            Err(AiError::LlmUnavailable(_))
        ));
    }

    #[test]
    fn is_ready_checks_model_is_pulled() {
        let (port, h) =
            serve_once("HTTP/1.0 200 OK\r\n\r\n{\"models\":[{\"name\":\"llama3:8b\"}]}");
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert!(!c.is_ready().unwrap());
        h.join().unwrap();
        let (port, h) =
            serve_once("HTTP/1.0 200 OK\r\n\r\n{\"models\":[{\"name\":\"qwen2.5:7b-instruct\"}]}");
        let c = OllamaClient::new(DEFAULT_MODEL, port).unwrap();
        assert!(c.is_ready().unwrap());
        h.join().unwrap();
    }

    #[test]
    fn chunked_and_malformed_responses_are_rejected() {
        assert!(parse_response(b"garbage").is_err());
        assert!(parse_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
        )
        .is_err());
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\n\r\nbody").unwrap(),
            b"body"
        );
    }
}
