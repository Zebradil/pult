//! `pult sync` (spec §6).

use std::process::ExitCode;

use anyhow::Result;
use pult_core::config::{self, Config};
use pult_core::owners::OwnersFile;
use pult_core::rules::Triage;
use pult_core::sink::{NotifyCommand, Sink};
use pult_core::store::Store;
use pult_core::sync::{self, Syncer};

use crate::Global;
use crate::forges::{self, Forges};

#[derive(clap::Args)]
pub struct Args {
    /// Sync only this connection (repeatable) [default: all]
    #[arg(long, value_name = "ID")]
    connection: Vec<String>,
    /// Poll the whole inbox and ignore the poll interval
    #[arg(long)]
    full: bool,
}

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let triage = Triage::load(&config_dir.join("triage.toml"))?;
    let owners = OwnersFile::load(&config_dir.join("owners.toml"))?;
    let connections = forges::select(&config, &args.connection)?;
    let Some(_lock) = sync::lock(&state_dir)? else {
        eprintln!("another pult sync is running; skipping this run");
        return Ok(ExitCode::SUCCESS);
    };
    let store = Store::open(&state_dir)?;
    let forges = Forges::new(&config);
    let sink = NotifyCommand::new(triage.notify_command.clone());
    let sink = sink.as_ref().map(|s| s as &dyn Sink);
    let result = Syncer {
        store: &store,
        triage: &triage,
        owners: &owners,
        forges: &forges,
        sink,
    }
    .run(
        &connections,
        args.full,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    );
    sync::report_failure(&state_dir, sink, &result, &mut std::io::stderr().lock());
    result?;
    Ok(ExitCode::SUCCESS)
}
