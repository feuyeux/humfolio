#![forbid(unsafe_code)]

//! Humfolio transactional project service, `redb` persistence, and atomic disk layout (`WP-02`).

pub mod layout;
pub mod service;
pub mod store;

pub use layout::{atomic_write_bytes, DataDir, SweepReport, WriteFault};
pub use service::{ArrangeRequest, JobEvent, ProjectService};
pub use store::{IdempotencyEntry, ProjectSnapshot};
