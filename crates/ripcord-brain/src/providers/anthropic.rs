//! Claude through the official Anthropic Rust SDK.
//!
//! The SDK is async, so each request runs on a small current-thread tokio runtime inside the
//! background thread that [`spawn_stream`] provides. Credentials come from the SDK's own
//! environment resolution; this module never reads, stores or prints a key.

use anthropic::types::beta::messages::{
    BetaCacheControl, BetaEffortLevel, BetaFallbacksParam, BetaMessageParam, BetaOutputConfig,
    BetaStopReason, BetaTextBlockParam, MessageCreateParams,
};
use anthropic::{ApiErrorKind, CallError, Client, StreamError};

use crate::model::{spawn_stream, ChatModel, ChatRequest, ChatStream, StreamSink};

pub const CLAUDE_OPUS: &str = "claude-opus-5-5";
pub const CLAUDE_HAIKU: &str = "claude-haiku-5-5";
pub const CLAUDE_SONNET: &str = "claude-sonnet-5-5";
pub const CLAUDE_FABLE: &str = "claude-fable-5-2";
pub const DEFAULT_MODEL: &str = CLAUDE_OPUS;

/// The beta that turns on server-side refusal fallbacks.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// Models that accept `fallbacks: "default"`.
const FALLBACK_MODELS: [&str; 5] = [
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-5",
];

/// How hard the model thinks before it answers. Lower is faster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Effort {
    fn level(self) -> BetaEffortLevel {
        match self {
            Effort::Low => BetaEffortLevel::Low,
            Effort::Medium => BetaEffortLevel::Medium,
            Effort::High => BetaEffortLevel::High,
            Effort::XHigh => BetaEffortLevel::XHigh,
            Effort::Max => BetaEffortLevel::Max,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnthropicConfig {
    pub model: String,
    /// `None` leaves the choice to the API.
    pub effort: Option<Effort>,
    /// Ask the server to retry on a fallback model when the first one refuses. Only sent for
    /// models that support it.
    pub fallbacks: bool,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.into(),
            // The planner writes a few short lines and latency matters.
            effort: Some(Effort::Low),
            fallbacks: true,
        }
    }
}

impl AnthropicConfig {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    pub fn with_effort(mut self, effort: Option<Effort>) -> Self {
        self.effort = effort;
        self
    }

    pub fn with_fallbacks(mut self, fallbacks: bool) -> Self {
        self.fallbacks = fallbacks;
        self
    }

    fn sends_fallbacks(&self) -> bool {
        self.fallbacks && FALLBACK_MODELS.contains(&self.model.as_str())
    }
}

pub struct AnthropicModel {
    config: AnthropicConfig,
}

impl AnthropicModel {
    pub fn new(config: AnthropicConfig) -> Self {
        Self { config }
    }

    /// The default model, with the default settings.
    pub fn opus() -> Self {
        Self::new(AnthropicConfig::default())
    }

    pub fn config(&self) -> &AnthropicConfig {
        &self.config
    }
}

impl Default for AnthropicModel {
    fn default() -> Self {
        Self::opus()
    }
}

/// Build the request. Kept apart from the network call so it can be checked on its own.
///
/// Current Claude models take no `thinking`, `temperature`, `top_p` or `top_k`, no prefill and no
/// forced tool choice, so none of those are ever set. Depth is controlled by effort alone.
pub fn build_params(config: &AnthropicConfig, request: &ChatRequest) -> MessageCreateParams {
    // The system prompt is the same on every call, so it is cached. The user message is not.
    let system = BetaTextBlockParam::new(request.system.clone()).cache_control(BetaCacheControl::ephemeral());
    let mut params = MessageCreateParams::new(
        config.model.as_str(),
        [BetaMessageParam::user(request.user.as_str())],
        i64::from(request.max_tokens),
    )
    .system([system]);
    if let Some(effort) = config.effort {
        params = params.output_config(BetaOutputConfig::new().effort(effort.level()));
    }
    if config.sends_fallbacks() {
        params = params
            .add_beta(FALLBACK_BETA)
            .fallbacks(BetaFallbacksParam::Default);
    }
    params
}

impl ChatModel for AnthropicModel {
    fn start(&self, request: ChatRequest) -> Box<dyn ChatStream> {
        let config = self.config.clone();
        spawn_stream(move |sink| {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(_) => return sink.fail("could not start the network runtime"),
            };
            runtime.block_on(run(&config, &request, sink));
        })
    }

    fn name(&self) -> String {
        format!("anthropic/{}", self.config.model)
    }
}

async fn run(config: &AnthropicConfig, request: &ChatRequest, sink: StreamSink) {
    let client = match Client::from_env() {
        Ok(client) => client,
        Err(_) => {
            return sink.fail("no Anthropic credentials found; run `ant auth login` or set ANTHROPIC_API_KEY")
        }
    };
    let params = build_params(config, request);
    let mut stream = match client.beta().messages().create_stream(params).accumulate().await {
        Ok(stream) => stream,
        Err(error) => return sink.fail(describe_call_error(&error)),
    };
    loop {
        match stream.try_next().await {
            Ok(Some(event)) => {
                if let Some(text) = event.text_delta() {
                    if !sink.delta(text) {
                        return;
                    }
                }
            }
            Ok(None) => break,
            Err(error) => return sink.fail(describe_stream_error(&error)),
        }
    }
    let message = match stream.final_message().await {
        Ok(message) => message,
        Err(error) => return sink.fail(describe_stream_error(&error)),
    };
    match message.stop_reason {
        Some(BetaStopReason::Refusal) => sink.fail("the model declined this request"),
        Some(BetaStopReason::MaxTokens) => sink.fail("the reply was cut off at the token limit"),
        _ => sink.done(),
    }
}

fn describe_kind(kind: ApiErrorKind) -> Option<&'static str> {
    Some(match kind {
        ApiErrorKind::Authentication => "the Anthropic API key was rejected",
        ApiErrorKind::PermissionDenied => "the Anthropic API key is not allowed to use this model",
        ApiErrorKind::PaymentRequired => "the Anthropic account has a billing problem",
        ApiErrorKind::NotFound => "the model was not found",
        ApiErrorKind::RateLimit => "rate limited by the Anthropic API",
        ApiErrorKind::Overloaded | ApiErrorKind::ServiceUnavailable => "the Anthropic API is overloaded",
        ApiErrorKind::BadRequest | ApiErrorKind::UnprocessableEntity => {
            "the Anthropic API rejected the request"
        }
        _ => return None,
    })
}

fn short(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

fn describe_call_error(error: &CallError) -> String {
    match error {
        CallError::Api(e) => describe_kind(e.kind()).map_or_else(
            || format!("the Anthropic API failed: {}", short(&e.to_string())),
            String::from,
        ),
        CallError::Timeout(_) => "the Anthropic API did not answer in time".into(),
        CallError::Connection(_) => "could not reach the Anthropic API".into(),
        other => format!("the Anthropic request failed: {}", short(&other.to_string())),
    }
}

fn describe_stream_error(error: &StreamError) -> String {
    match error {
        StreamError::Timeout(_) => "the Anthropic API stopped sending".into(),
        StreamError::Connection(_) => "the connection to the Anthropic API was lost".into(),
        other => format!("the Anthropic stream failed: {}", short(&other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn ask() -> ChatRequest {
        ChatRequest {
            system: "You plan steps.".into(),
            user: "open the mail".into(),
            max_tokens: 300,
        }
    }

    fn json(config: &AnthropicConfig) -> Value {
        serde_json::to_value(build_params(config, &ask())).expect("params serialize")
    }

    #[test]
    fn the_default_is_opus_with_low_effort_and_fallbacks() {
        let config = AnthropicConfig::default();
        assert_eq!(config.model, "claude-opus-5-5");
        assert_eq!(config.effort, Some(Effort::Low));
        assert!(config.fallbacks);
        assert_eq!(AnthropicModel::opus().name(), "anthropic/claude-opus-5-5");
    }

    #[test]
    fn model_constants_are_exact() {
        assert_eq!(CLAUDE_HAIKU, "claude-haiku-5-5");
        assert_eq!(CLAUDE_SONNET, "claude-sonnet-5-5");
        assert_eq!(CLAUDE_FABLE, "claude-fable-5-2");
    }

    #[test]
    fn the_request_has_effort_a_cached_system_and_no_sampling_or_thinking() {
        let body = json(&AnthropicConfig::default());
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["max_tokens"], 300);
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["system"][0]["text"], "You plan steps.");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["messages"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["messages"][0]["role"], "user");
        for key in ["thinking", "temperature", "top_p", "top_k", "tool_choice"] {
            assert!(body.get(key).is_none(), "{key} must not be sent");
        }
    }

    #[test]
    fn fallbacks_are_sent_only_for_the_listed_models() {
        for model in FALLBACK_MODELS {
            let body = json(&AnthropicConfig::new(model));
            assert_eq!(body["fallbacks"], "default", "{model}");
        }
        for model in [CLAUDE_HAIKU, "claude-something-else"] {
            assert!(
                json(&AnthropicConfig::new(model)).get("fallbacks").is_none(),
                "{model}"
            );
        }
        let off = AnthropicConfig::new(CLAUDE_OPUS).with_fallbacks(false);
        assert!(json(&off).get("fallbacks").is_none());
    }

    #[test]
    fn the_fallback_beta_goes_out_with_the_fallbacks() {
        let with = build_params(&AnthropicConfig::default(), &ask());
        let without = build_params(&AnthropicConfig::new(CLAUDE_HAIKU), &ask());
        let betas = |p: &MessageCreateParams| -> Vec<String> {
            p.betas.iter().flatten().map(|b| b.as_ref().to_string()).collect()
        };
        assert_eq!(betas(&with), [FALLBACK_BETA]);
        assert!(betas(&without).is_empty());
    }

    #[test]
    fn effort_can_be_changed_or_left_out() {
        let high = AnthropicConfig::default().with_effort(Some(Effort::High));
        assert_eq!(json(&high)["output_config"]["effort"], "high");
        let none = AnthropicConfig::default().with_effort(None);
        assert!(json(&none).get("output_config").is_none());
    }
}
