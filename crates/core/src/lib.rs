//! Forge-neutral core of pult: store, rules, proposals and the command/query API.
//!
//! Module layout and ownership: docs/architecture.md. Behaviour: docs/spec.md.

pub mod api;
pub mod config;
pub mod domain;
pub mod forge;
pub mod owners;
pub mod rules;
pub mod secret;
pub mod store;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
