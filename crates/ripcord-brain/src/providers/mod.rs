//! Adapters that turn a real model provider into a [`crate::model::ChatModel`].
//!
//! Each adapter sits behind a cargo feature, so a default build has no network code at all.
//!
//! - `openai`: [`openai_compat`], for OpenAI-compatible servers such as Ollama and LM Studio.
//! - `anthropic`: [`anthropic`], for Claude through the official Anthropic SDK.

#[cfg(feature = "anthropic")]
pub mod anthropic;
#[cfg(feature = "openai")]
pub mod openai_compat;
