//! A chat model for any server that speaks the OpenAI chat completions protocol: Ollama,
//! LM Studio, llama.cpp server, vLLM and OpenAI itself.
//!
//! The request is a blocking streaming POST on a background thread. The reply is read as server
//! sent events and each piece of text goes straight to the stream.

use std::io::{BufRead, BufReader};
use std::time::Duration;

use serde_json::{json, Value};

use crate::model::{spawn_stream, ChatModel, ChatRequest, ChatStream, StreamSink};

/// Which JSON field carries the reply length limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenField {
    /// `max_tokens`. Understood by Ollama, LM Studio, llama.cpp and vLLM.
    MaxTokens,
    /// `max_completion_tokens`. Required by OpenAI's newer models.
    MaxCompletionTokens,
}

impl TokenField {
    fn key(self) -> &'static str {
        match self {
            TokenField::MaxTokens => "max_tokens",
            TokenField::MaxCompletionTokens => "max_completion_tokens",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpenAiCompat {
    /// Everything before `/chat/completions`, such as `http://localhost:11434/v1`.
    pub base_url: String,
    /// Sent as a bearer token when set. Local servers usually need none.
    pub api_key: Option<String>,
    pub model: String,
    pub token_field: TokenField,
    pub temperature: Option<f32>,
    pub connect_timeout: Duration,
    /// How long to wait for the next piece of the reply.
    pub read_timeout: Duration,
}

impl OpenAiCompat {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: None,
            model: model.into(),
            token_field: TokenField::MaxTokens,
            temperature: None,
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(60),
        }
    }

    /// A local Ollama server on its default port.
    pub fn ollama(model: impl Into<String>) -> Self {
        Self::new("http://localhost:11434/v1", model)
    }

    /// A local LM Studio server on its default port.
    pub fn lm_studio(model: impl Into<String>) -> Self {
        Self::new("http://localhost:1234/v1", model)
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    pub fn with_token_field(mut self, field: TokenField) -> Self {
        self.token_field = field;
        self
    }

    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn with_read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = timeout;
        self
    }

    fn url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    fn body(&self, request: &ChatRequest) -> Value {
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "messages": [
                {"role": "system", "content": request.system},
                {"role": "user", "content": request.user},
            ],
        });
        body[self.token_field.key()] = json!(request.max_tokens);
        if let Some(t) = self.temperature {
            body["temperature"] = json!(t);
        }
        body
    }
}

impl ChatModel for OpenAiCompat {
    fn start(&self, request: ChatRequest) -> Box<dyn ChatStream> {
        let config = self.clone();
        spawn_stream(move |sink| run(&config, &request, sink))
    }

    fn name(&self) -> String {
        format!("openai-compat/{}", self.model)
    }
}

fn run(config: &OpenAiCompat, request: &ChatRequest, sink: StreamSink) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(config.connect_timeout))
        .timeout_recv_body(Some(config.read_timeout))
        .timeout_recv_response(Some(config.read_timeout))
        .http_status_as_error(false)
        .build()
        .into();
    let mut http = agent
        .post(config.url())
        .header("User-Agent", "ripcord")
        .header("Accept", "text/event-stream");
    if let Some(key) = &config.api_key {
        http = http.header("Authorization", format!("Bearer {key}"));
    }
    let mut response = match http
        .header("Content-Type", "application/json")
        .send(config.body(request).to_string())
    {
        Ok(response) => response,
        Err(error) => return sink.fail(describe_transport_error(&error)),
    };
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let body = response.body_mut().read_to_string().unwrap_or_default();
        return sink.fail(format!(
            "the model server answered {status}: {}",
            excerpt(&body, 200)
        ));
    }
    let mut lines = BufReader::new(response.body_mut().as_reader());
    let mut parser = SseParser::default();
    let mut line = String::new();
    loop {
        line.clear();
        match lines.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return sink.fail("the connection to the model server was lost"),
        }
        match parser.feed_line(&line) {
            Event::Delta(text) => {
                if !sink.delta(text) {
                    return;
                }
            }
            Event::Done => break,
            Event::Error(message) => return sink.fail(format!("the model server reported: {message}")),
            Event::None => {}
        }
    }
    if parser.truncated() {
        sink.fail("the reply was cut off at the token limit");
    } else {
        sink.done();
    }
}

fn describe_transport_error(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => "the model server did not answer in time".into(),
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound | ureq::Error::Io(_) => {
            "could not reach the model server".into()
        }
        other => format!(
            "the request to the model server failed: {}",
            excerpt(&other.to_string(), 200)
        ),
    }
}

/// The first `max` characters of `text`, on one line.
fn excerpt(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(max).collect()
}

/// What one line of the event stream means.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A piece of the reply.
    Delta(String),
    /// The server sent `[DONE]`.
    Done,
    /// The server sent an error object.
    Error(String),
    /// Nothing to act on: a comment, a blank line, an empty piece or a field this adapter ignores.
    None,
}

/// Reads server sent events line by line. Holds no network state, so it can be tested alone.
#[derive(Debug, Default)]
pub struct SseParser {
    finish_reason: Option<String>,
}

impl SseParser {
    /// Feed one line, with or without its line ending.
    pub fn feed_line(&mut self, line: &str) -> Event {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() || line.starts_with(':') {
            return Event::None;
        }
        let Some(data) = line.strip_prefix("data:") else {
            return Event::None;
        };
        let data = data.trim();
        if data == "[DONE]" {
            return Event::Done;
        }
        let Ok(json) = serde_json::from_str::<Value>(data) else {
            return Event::None;
        };
        if let Some(error) = json.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .unwrap_or("unknown error");
            return Event::Error(excerpt(message, 200));
        }
        let choice = &json["choices"][0];
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish_reason = Some(reason.to_string());
        }
        match choice["delta"]["content"].as_str() {
            Some(text) if !text.is_empty() => Event::Delta(text.to_string()),
            _ => Event::None,
        }
    }

    /// Feed a block of bytes that holds whole lines. Returns every event in it.
    pub fn feed(&mut self, text: &str) -> Vec<Event> {
        text.split_inclusive('\n')
            .map(|line| self.feed_line(line))
            .filter(|event| *event != Event::None)
            .collect()
    }

    /// The finish reason the server gave, if any.
    pub fn finish_reason(&self) -> Option<&str> {
        self.finish_reason.as_deref()
    }

    /// Whether the token limit ended the reply.
    pub fn truncated(&self) -> bool {
        self.finish_reason() == Some("length")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StreamPoll;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    fn chunk(content: &str, finish: Option<&str>) -> String {
        let finish = finish.map_or("null".to_string(), |f| format!("\"{f}\""));
        format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":{finish}}}]}}\n\n",
            serde_json::to_string(content).unwrap()
        )
    }

    #[test]
    fn parses_a_text_delta() {
        let mut p = SseParser::default();
        assert_eq!(
            p.feed_line(chunk("hi", None).trim_end()),
            Event::Delta("hi".into())
        );
    }

    #[test]
    fn handles_crlf_comments_blank_lines_and_done() {
        let mut p = SseParser::default();
        let stream = format!(
            ": keep-alive\r\n\r\n{}\r\ndata: [DONE]\r\n",
            chunk("a", None).trim_end().replace('\n', "\r\n")
        );
        assert_eq!(p.feed(&stream), vec![Event::Delta("a".into()), Event::Done]);
        assert!(!p.truncated());
    }

    #[test]
    fn empty_and_null_content_are_skipped() {
        let mut p = SseParser::default();
        assert_eq!(
            p.feed_line(r#"data: {"choices":[{"delta":{"content":""}}]}"#),
            Event::None
        );
        assert_eq!(
            p.feed_line(r#"data: {"choices":[{"delta":{"content":null}}]}"#),
            Event::None
        );
        assert_eq!(
            p.feed_line(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#),
            Event::None
        );
        assert_eq!(p.feed_line(r#"data: {"choices":[]}"#), Event::None);
    }

    #[test]
    fn data_without_a_space_and_garbage_lines() {
        let mut p = SseParser::default();
        assert_eq!(
            p.feed_line(r#"data:{"choices":[{"delta":{"content":"x"}}]}"#),
            Event::Delta("x".into())
        );
        assert_eq!(p.feed_line("data: not json"), Event::None);
        assert_eq!(p.feed_line("event: ping"), Event::None);
    }

    #[test]
    fn finish_reason_length_means_truncated() {
        let mut p = SseParser::default();
        p.feed_line(chunk("end", Some("length")).trim_end());
        assert_eq!(p.finish_reason(), Some("length"));
        assert!(p.truncated());
        let mut q = SseParser::default();
        q.feed_line(chunk("end", Some("stop")).trim_end());
        assert!(!q.truncated());
    }

    #[test]
    fn an_error_object_is_reported() {
        let mut p = SseParser::default();
        let event = p.feed_line(r#"data: {"error":{"message":"model not found","type":"x"}}"#);
        assert_eq!(event, Event::Error("model not found".into()));
        assert_eq!(
            p.feed_line(r#"data: {"error":"boom"}"#),
            Event::Error("boom".into())
        );
    }

    #[test]
    fn the_body_uses_the_chosen_token_field() {
        let request = ChatRequest {
            system: "s".into(),
            user: "u".into(),
            max_tokens: 50,
        };
        let body = OpenAiCompat::ollama("m").body(&request);
        assert_eq!(body["max_tokens"], 50);
        assert!(body.get("max_completion_tokens").is_none());
        assert!(body.get("temperature").is_none());
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["stream"], true);
        let body = OpenAiCompat::new("http://x/v1/", "m")
            .with_token_field(TokenField::MaxCompletionTokens)
            .with_temperature(0.5)
            .body(&request);
        assert_eq!(body["max_completion_tokens"], 50);
        assert!(body.get("max_tokens").is_none());
        assert_eq!(body["temperature"], 0.5);
        assert_eq!(
            OpenAiCompat::lm_studio("m").url(),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(
            OpenAiCompat::new("http://x/v1/", "m").url(),
            "http://x/v1/chat/completions"
        );
        assert_eq!(OpenAiCompat::ollama("qwen").name(), "openai-compat/qwen");
    }

    /// Serve one canned response. Returns the base URL and a handle yielding the request text.
    fn serve(response: String) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&seen).to_string();
                if let Some(at) = text.find("\r\n\r\n") {
                    let length = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if seen.len() >= at + 4 + length {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            socket.write_all(response.as_bytes()).unwrap();
            socket.flush().unwrap();
            String::from_utf8_lossy(&seen).to_string()
        });
        (url, handle)
    }

    fn chunked(body: &str) -> String {
        let mut out = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
        // Split in awkward places, so events straddle chunk boundaries.
        let bytes = body.as_bytes();
        for part in bytes.chunks(17) {
            out.push_str(&format!(
                "{:x}\r\n{}\r\n",
                part.len(),
                String::from_utf8_lossy(part)
            ));
        }
        out.push_str("0\r\n\r\n");
        out
    }

    fn drain(stream: &mut dyn ChatStream) -> (String, StreamPoll) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut text = String::new();
        loop {
            match stream.poll() {
                StreamPoll::Delta(d) => text.push_str(&d),
                StreamPoll::Pending => {
                    assert!(Instant::now() < deadline, "stream never ended");
                    std::thread::sleep(Duration::from_millis(2));
                }
                end => return (text, end),
            }
        }
    }

    fn ask() -> ChatRequest {
        ChatRequest {
            system: "sys".into(),
            user: "usr".into(),
            max_tokens: 64,
        }
    }

    #[test]
    fn streams_text_and_finishes() {
        let body = format!(
            ": hello\n\n{}{}{}data: [DONE]\n\n",
            chunk("click ", None),
            chunk("3\nlook\n", None),
            chunk("", Some("stop"))
        );
        let (url, server) = serve(chunked(&body));
        let model = OpenAiCompat::new(url, "m").with_api_key("sk-secret");
        let mut stream = model.start(ask());
        assert_eq!(
            drain(stream.as_mut()),
            ("click 3\nlook\n".into(), StreamPoll::Done)
        );
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions"));
        assert!(request.contains("Bearer sk-secret"));
        assert!(request.to_ascii_lowercase().contains("user-agent: ripcord"));
        assert!(request.contains("\"max_tokens\":64"));
    }

    #[test]
    fn no_key_means_no_authorization_header() {
        let (url, server) = serve(chunked("data: [DONE]\n\n"));
        let mut stream = OpenAiCompat::new(url, "m").start(ask());
        assert_eq!(drain(stream.as_mut()).1, StreamPoll::Done);
        assert!(!server
            .join()
            .unwrap()
            .to_ascii_lowercase()
            .contains("authorization"));
    }

    #[test]
    fn a_server_error_fails_with_status_and_a_short_body() {
        let body = "x".repeat(500);
        let response = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (url, server) = serve(response);
        let mut stream = OpenAiCompat::new(url, "m").with_api_key("sk-secret").start(ask());
        let (_, end) = drain(stream.as_mut());
        let StreamPoll::Failed(reason) = end else {
            panic!("expected a failure, got {end:?}");
        };
        server.join().unwrap();
        assert!(reason.contains("500"), "{reason}");
        assert!(reason.len() < 300, "{reason}");
        assert!(!reason.contains("sk-secret"));
    }

    #[test]
    fn a_reply_cut_off_by_the_limit_fails() {
        let body = format!(
            "{}{}data: [DONE]\n\n",
            chunk("click 3\nlo", None),
            chunk("", Some("length"))
        );
        let (url, server) = serve(chunked(&body));
        let mut stream = OpenAiCompat::new(url, "m").start(ask());
        let (text, end) = drain(stream.as_mut());
        server.join().unwrap();
        assert_eq!(text, "click 3\nlo");
        assert_eq!(
            end,
            StreamPoll::Failed("the reply was cut off at the token limit".into())
        );
    }

    #[test]
    fn an_unreachable_server_fails_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let mut stream = OpenAiCompat::new(url, "m").start(ask());
        assert!(matches!(drain(stream.as_mut()).1, StreamPoll::Failed(_)));
    }
}
