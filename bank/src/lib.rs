#![forbid(unsafe_code)]
//! Saltation bank server library. The binary in `main.rs` wires it together;
//! integration tests build the same routers through [`app`].

pub mod app;
pub mod core_rpc;
pub mod features;
pub mod shared;

pub use bank_common::sql_stmt;
