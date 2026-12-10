//! `pult owners generate` (spec §7.3).

use std::process::ExitCode;

use anyhow::Result;
use jiff::{Timestamp, Unit};
use pult_core::config::{self, Config};
use pult_core::domain::RepoName;
use pult_core::generate;
use pult_core::owners;
use pult_core::store::Store;

use crate::Global;
use crate::forges::{self, Forges};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Rewrite owners.toml from CODEOWNERS and repository permissions
    Generate(GenerateArgs),
}

#[derive(clap::Args)]
pub struct GenerateArgs {
    /// Generate for this connection only (repeatable) [default: all]
    #[arg(long, value_name = "ID")]
    connection: Vec<String>,
    /// Also judge this repository, besides those in the store (repeatable)
    #[arg(long, value_name = "OWNER/NAME", value_parser = repo_name)]
    repo: Vec<RepoName>,
}

pub fn run(global: &Global, command: &Command) -> Result<ExitCode> {
    let Command::Generate(args) = command;
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let connections = forges::select(&config, &args.connection)?;
    let store = Store::open(&state_dir)?;
    let path = config_dir.join("owners.toml");
    let counts = generate::generate(
        &path,
        &store,
        &Forges::new(&config),
        &connections,
        &args.repo,
        Timestamp::now().round(Unit::Second)?,
    )?;
    println!(
        "{}: {} added, {} changed, {} removed",
        path.display(),
        counts.added,
        counts.changed,
        counts.removed
    );
    Ok(ExitCode::SUCCESS)
}

fn repo_name(s: &str) -> Result<RepoName, String> {
    if owners::valid_pattern(s) && !s.ends_with("/*") {
        Ok(RepoName(s.to_owned()))
    } else {
        Err(format!("{s:?} is not owner/name"))
    }
}
