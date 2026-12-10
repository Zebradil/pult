//! `pult inbox` (spec §9): not implemented yet (M6).

use std::process::ExitCode;
use std::str::FromStr;

use anyhow::{Result, bail};
use pult_core::domain::{ParseError, Tier};

use crate::Global;

#[derive(clap::Args)]
pub struct Args {
    /// Only items with this tier; `none` for threads no rule matched (repeatable)
    #[arg(long, value_name = "TIER")]
    pub tier: Vec<TierFilter>,
    /// Only threads whose repository matches owner/repo or owner/* (repeatable)
    #[arg(long, value_name = "PATTERN")]
    pub repo: Vec<String>,
    /// Only threads of this connection (repeatable)
    #[arg(long, value_name = "ID")]
    pub connection: Vec<String>,
    /// At most this many items
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Print the attention items as JSON and exit
    #[arg(long)]
    pub json: bool,
}

/// A `--tier` value: a tier, or `none` for threads without a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TierFilter(pub Option<Tier>);

impl FromStr for TierFilter {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self(None)),
            _ => s.parse().map(|t| Self(Some(t))),
        }
    }
}

pub fn run(_global: &Global, _args: &Args) -> Result<ExitCode> {
    bail!("pult inbox is not implemented yet")
}
