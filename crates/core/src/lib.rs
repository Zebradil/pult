//! Forge-neutral core of pult: store, rules, proposals and the command/query API.
//!
//! Module layout and ownership: docs/architecture.md. Behaviour: docs/spec.md.

pub mod adoption;
pub mod api;
pub mod config;
pub mod domain;
pub mod forge;
pub mod generate;
pub mod owners;
pub mod rules;
pub mod secret;
pub mod sink;
pub mod store;
pub mod sync;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
