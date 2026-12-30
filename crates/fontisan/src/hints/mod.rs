//! Hinting verification and preservation helpers (Ruby `Fontisan::Hints`):
//! bounded TrueType bytecode and CFF/CFF2 hint verification, plus the
//! hint-loss policy for outline conversion.
pub mod bytecode_verifier;
pub mod cff_hint_verifier;
pub(crate) mod hint_loss;

pub use bytecode_verifier::{
    BytecodeLimits, BytecodeVerifier, BytecodeVerifierOptions, Finding, MAX_CALL_DEPTH,
    MAX_LOOPCALL, MAX_STEPS,
};
pub use cff_hint_verifier::{CffHintLimits, CffHintVerifier};
