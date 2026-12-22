//! # oxid-qr2d — el laboratorio en un único binario
//!
//! Servidor `axum` que embebe el IDE web (HTML + CSS + JS vanilla, vía
//! `include_str!`) y expone:
//!
//! * `GET /`             → IDE
//! * `GET /api/examples` → currículum de lecciones `.qr2` (cada una puede traer su panel `ui`)
//! * `GET /api/system`   → RAM, núcleos y GPU del anfitrión (para el RAM Guard)
//! * `GET /ws`           → sesión de debugging (JSON de control + frames binarios)
//! * `/api/ibm/*`        → puente con IBM Quantum Platform (ver [`ibm`])
//!
//! El mismo binario también funciona sin IDE: `oxid-qr2d export` y `oxid-qr2d run` (ver [`cli`]).
//!
//! El servidor es **genérico**: no conoce ningún algoritmo. Lo específico de
//! cada demo vive en su `.qr2` (circuito + `param` + panel `ui`) y en la caja
//! de herramientas clásica `qr2_crypto::calls`, que se invoca por nombre.

pub mod cli;
pub mod examples;
pub mod ibm;
pub mod server;
pub mod session;
pub mod system;
