//! `pult adoption` (spec §12): not implemented yet (M8).

use std::process::ExitCode;

use anyhow::{Result, bail};

use crate::Global;

#[derive(clap::Args)]
pub struct Args {
    /// Print the report as JSON
    #[arg(long)]
    pub json: bool,
    /// Print each release PR's changelog under its row
    #[arg(long)]
    pub changelog: bool,
}

pub fn run(_global: &Global, _args: &Args) -> Result<ExitCode> {
    bail!("pult adoption is not implemented yet")
}
