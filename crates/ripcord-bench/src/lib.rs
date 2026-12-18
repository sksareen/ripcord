//! The Ripcord benchmark and CI gate.
//!
//! Tasks are JSON files under `bench/tasks`. Each one runs on the in-memory fakes, is audited from
//! its session log alone, and is compared against a committed baseline. Latencies come from the
//! fake clock: they measure the shape of the pipeline, not real speed.

pub mod audit;
pub mod gate;
pub mod report;
pub mod runner;
pub mod task;

pub use audit::{audit, AuditReport};
pub use runner::{evaluate, run_all, Metrics, RunReport, Summary, TaskResult};
pub use task::{load_tasks, workspace_root, Task};
