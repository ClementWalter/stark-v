//! The field-independent front end of the AIR languages.
//!
//! It owns the statements every backend shares, their parser and the
//! compile-time integers that unroll them. It fixes no field, no bus argument
//! and no degree bound: a backend lowers the statements, and adds its own
//! through [`Extension`].

mod ast;
mod expand;
mod parse;

pub use ast::{Extension, Function, Param, Stmt};
pub use expand::{index_eval, substitute};
pub use parse::{next_is, parse_block};
