//! Ripcord brain: how a request becomes a plan.
//!
//! - [`lang`]: the plan language a model writes, one command per line.
//! - [`listing`]: the screen as numbered text, and commands resolved back into actions.
//! - [`prompt`]: what the text planner says to a model.
//! - [`model`]: the two traits a model provider implements, and scripted models for tests.
//! - [`providers`]: model adapters behind cargo features: `openai` (OpenAI-compatible servers) and
//!   `anthropic` (Claude).
//! - [`planner`]: a [`ripcord_core::Planner`] that acts on a model's reply while it streams.
//! - [`ladder`]: the router that tries the cheapest planner first.
//!
//! Nothing in this crate touches the network unless a provider feature is enabled, and nothing
//! in it decides what is allowed: every step goes through the session's gate like any other.

pub mod ladder;
pub mod lang;
pub mod listing;
pub mod model;
pub mod planner;
pub mod prompt;
pub mod providers;

pub use ladder::Ladder;
pub use listing::{Limits, Listing};
pub use model::{ChatModel, ChatRequest, ChatStream, StreamPoll};
pub use planner::{BrainConfig, BrainStats, StreamingPlanner, REPEATED};
