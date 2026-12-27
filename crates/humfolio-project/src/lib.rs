#![forbid(unsafe_code)]

//! Humfolio transactional project service, `redb` persistence, and atomic disk layout (`WP-02`).

#![expect(
    clippy::fn_params_excessive_bools,
    reason = "Public command signatures mirror the normative request contract, whose flags are explicit booleans."
)]

pub mod arrangement_ops;
pub mod layout;
pub mod service;
pub mod store;

pub use layout::{atomic_write_bytes, DataDir, SweepReport, WriteFault};
pub use service::{ArrangeRequest, JobEvent, ProjectService};
pub use store::{IdempotencyEntry, ProjectSnapshot};
