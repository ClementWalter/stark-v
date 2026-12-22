//! Forged executions of leanVM, judged by the relations its proof system proves: the bus multisets, the nonzero
//! counts, the constraints and the virtual KECCAK words, all evaluated from `verifier::layout`.
//!
//! A [`Machine`] is a stated program, a memory image and the rows a prover claims. It holds whatever it is given, so
//! a test breaks one rule and reads which one [`Machine::violations`] reports.

mod boundary;
pub mod fixtures;
pub mod forgeries;
pub mod keccak;
#[path = "../../verifier/tests/support/keccak_model.rs"]
pub mod keccak_model;
mod machine;

pub use machine::{Machine, Violation, exit, g};
