//! `hg-download`: parallel range downloading with CDN failover, merge planning,
//! merge temp ownership, NAS export helpers and task view models.

pub mod cleanup;
pub mod decrypt;
pub mod extras;
pub mod merge_plan;
pub mod merge_runner;
pub mod nas;
pub mod parallel;
pub mod pipeline;
pub mod queue;
pub mod view_model;
