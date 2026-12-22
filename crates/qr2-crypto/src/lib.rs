//! # qr2-crypto — el lado clásico del laboratorio criptográfico
//!
//! * [`rsa`]: generación de claves RSA chicas, cifrado y descifrado de texto.
//! * [`shor`]: post-procesamiento de Shor (fracciones continuas → período →
//!   factores) y generador del programa `.qr2` semiclásico.
//! * [`calls`]: todo lo anterior como funciones invocables por nombre (JSON),
//!   que es como las usa el panel HTML de una lección a través del IDE.
//! * [`lattice`]: LWE de juguete, vector más cercano en 2D y un ML-KEM en miniatura.
//! * [`hash`]: SHA-256, firmas de Lamport y árboles de Merkle.
//! * [`pqc`]: extrapolación de recursos a RSA-2048 y comparativa con ML-KEM.

pub mod calls;
pub mod hash;
pub mod lattice;
pub mod pqc;
pub mod rsa;
pub mod shor;
