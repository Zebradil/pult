//! The `pult` binary: argument parsing and dispatch to `cmd/*` (docs/architecture.md §2.3).

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use pult_core::forge::ForgeError;

mod cmd {
    pub mod adoption;
    pub mod audit;
    pub mod deps;
    pub mod inbox;
    pub mod owners;
    pub mod serve;
    pub mod sync;
    pub mod triage;
}
mod forges;
mod term;
mod tui;
mod web;

/// A forge-neutral control desk over your repositories.
#[derive(Parser)]
#[command(name = "pult", version)]
struct Cli {
    #[command(flatten)]
    global: Global,
    #[command(subcommand)]
    command: Command,
}

/// Flags of every subcommand (spec §10.4).
#[derive(Args)]
struct Global {
    /// Config directory [default: $PULT_CONFIG_DIR, $XDG_CONFIG_HOME/pult, ~/.config/pult]
    #[arg(long, global = true, value_name = "DIR")]
    config_dir: Option<PathBuf>,
    /// State directory [default: $PULT_STATE_DIR, $XDG_STATE_HOME/pult, ~/.local/state/pult]
    #[arg(long, global = true, value_name = "DIR")]
    state_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Poll the forges, classify new notifications and store proposals
    Sync(cmd::sync::Args),
    /// Confirm or correct proposals, one rule's batch at a time
    Triage(cmd::triage::Args),
    /// List the threads that need you; mark them done or read
    Inbox(cmd::inbox::Args),
    /// List recorded forge writes, including failed attempts
    Audit(cmd::audit::Args),
    /// Generated repository ownership
    #[command(subcommand)]
    Owners(cmd::owners::Command),
    /// Library adoption and release status across repositories
    Adoption(cmd::adoption::Args),
    /// The dependency updates pult would propose; read-only
    Deps(cmd::deps::Args),
    /// Web dashboard over all repositories, refreshed in the background
    Serve(cmd::serve::Args),
    /// Full-screen inbox and triage views
    Tui(tui::Args),
}

/// A usage error found after parsing, such as an unknown connection; it exits 2 (spec §10.4).
#[derive(Debug)]
struct UsageError(String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let g = &cli.global;
    let result = match &cli.command {
        Command::Sync(args) => cmd::sync::run(g, args),
        Command::Triage(args) => cmd::triage::run(g, args),
        Command::Inbox(args) => cmd::inbox::run(g, args),
        Command::Audit(args) => cmd::audit::run(g, args),
        Command::Owners(command) => cmd::owners::run(g, command),
        Command::Adoption(args) => cmd::adoption::run(g, args),
        Command::Deps(args) => cmd::deps::run(g, args),
        Command::Serve(args) => cmd::serve::run(g, args),
        Command::Tui(args) => tui::run(g, args),
    };
    result.unwrap_or_else(|e| {
        eprintln!("{}", term::clean(&format!("error: {e:#}")));
        // A 403 on the notifications themselves, as a fine-grained token gets, also reaches here.
        let unauthorized = e.chain().any(|c| {
            matches!(
                c.downcast_ref(),
                Some(ForgeError::Unauthorized(_) | ForgeError::Forbidden(_))
            )
        });
        if unauthorized {
            eprintln!(
                "hint: check the connection's `token` in pult.toml: it must resolve to a user \
                 token that can read notifications"
            );
        }
        if e.chain().any(|c| c.is::<UsageError>()) {
            ExitCode::from(2)
        } else {
            ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn cli_is_consistent() {
        super::Cli::command().debug_assert();
    }
}
