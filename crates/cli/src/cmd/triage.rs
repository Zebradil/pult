//! `pult triage` (spec §8): not implemented yet (M5).

use std::process::ExitCode;

use anyhow::{Result, bail};
use pult_core::domain::Tier;

use crate::Global;

#[derive(clap::Args)]
pub struct Args {
    /// Only proposals of this rule (repeatable)
    #[arg(long, value_name = "NAME")]
    pub rule: Vec<String>,
    /// Only proposals with this tier (repeatable)
    #[arg(long, value_name = "TIER")]
    pub tier: Vec<Tier>,
    /// Only threads whose repository matches owner/repo or owner/* (repeatable)
    #[arg(long, value_name = "PATTERN")]
    pub repo: Vec<String>,
    /// Only threads of this connection (repeatable)
    #[arg(long, value_name = "ID")]
    pub connection: Vec<String>,
    /// At most this many rows per batch
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Print the pending proposals as JSON and exit
    #[arg(long)]
    pub json: bool,
}

pub fn run(_global: &Global, _args: &Args) -> Result<ExitCode> {
    bail!("pult triage is not implemented yet")
}
