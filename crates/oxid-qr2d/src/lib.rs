//! # oxid-qr2d — the whole lab in a single binary
//!
//! An `axum` server that embeds the web IDE (HTML + CSS + vanilla JS, through
//! `include_str!`) and exposes:
//!
//! * `GET /`             → the IDE, with what the user has stored
//! * `GET /api/examples` → the `.qr2` lessons (each one may bring its `ui` panel)
//! * `/api/exercises`    → the exercises and their grader (see [`exercises`])
//! * `GET /api/system`   → RAM, cores and GPU of this computer (for the RAM Guard)
//! * `GET /ws`           → debugging session (JSON control messages + binary frames)
//! * `/api/store/*`      → projects, answers and settings, in SQLite (see [`store`])
//! * `/api/ai/*`         → the assistant: settings, models and conversation (see [`ai`])
//! * `/api/ibm/*`        → bridge to IBM Quantum Platform (see [`ibm`])
//! * `/api/ionq/*`       → bridge to the simulators of IonQ Quantum Cloud (see [`ionq`])
//!
//! The same binary also works without the IDE: `oxid-qr2d export` and `oxid-qr2d run` (see [`cli`]).
//!
//! The server is **generic**: it knows no algorithm. What is specific to each
//! demo lives in its `.qr2` (circuit + `param` + `ui` panel) and in the
//! classical toolbox `qr2_crypto::calls`, which is called by name.

pub mod ai;
pub mod auto;
pub mod cli;
pub mod examples;
pub mod exercises;
pub mod estimator;
pub mod ibm;
pub mod ionq;
pub mod server;
pub mod session;
pub mod store;
pub mod system;
pub mod work;
