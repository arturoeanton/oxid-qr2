//! # qr2-crypto — the classical side of the cryptography lab
//!
//! * [`rsa`]: small RSA key generation, text encryption and decryption.
//! * [`shor`]: Shor post-processing (continued fractions → period →
//!   factors) and generator of the semiclassical `.qr2` program.
//! * [`calls`]: all of the above as functions callable by name (JSON), which
//!   is how a lesson's HTML panel uses them through the IDE.
//! * [`lattice`]: toy LWE, closest vector in 2D and a miniature ML-KEM.
//! * [`hash`]: SHA-256, Lamport signatures and Merkle trees.
//! * [`pqc`]: resource extrapolation to RSA-2048 and comparison with ML-KEM.

pub mod calls;
pub mod hash;
pub mod lattice;
pub mod pqc;
pub mod rsa;
pub mod shor;
