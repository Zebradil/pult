//! `pult serve` (spec §13): refresh the repository snapshot in the background, serve the page.

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::http::HeaderName;
use pult_core::adoption::{self, Library};
use pult_core::config::{self, Config};
use pult_core::dashboard::{self, Settings};
use pult_core::store::Store;

use crate::Global;
use crate::forges::Forges;
use crate::{term, web};

#[derive(clap::Args)]
pub struct Args {
    /// Address to listen on. There is no login: protect any other address yourself
    #[arg(long, value_name = "ADDR", default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,
    /// Minutes between two refreshes
    #[arg(long, value_name = "N", default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..))]
    pub refresh_minutes: u64,
    /// Let whoever this request header names merge bot pull requests with the connections'
    /// `write_app`. pult trusts the header, so only a proxy that sets it may reach the address
    #[arg(long, value_name = "HEADER")]
    pub user_header: Option<HeaderName>,
}

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    if config.connections.values().all(|c| c.scope.is_empty()) {
        bail!("pult.toml: no connection has a `scope`, so there are no repositories to show");
    }
    let writable = config.connections.values().any(|c| c.write_app.is_some());
    match (&args.user_header, writable) {
        (Some(_), false) => {
            bail!("--user-header: no connection in pult.toml has a `write_app` to merge with")
        }
        (None, true) => {
            eprintln!("read-only: `write_app` is not used without --user-header");
        }
        _ => {}
    }
    let libraries = match config_dir.join("adoption.toml").exists() {
        true => adoption::load(&config_dir)?,
        false => Vec::new(),
    };
    let settings = Settings::load(&config_dir)?;
    // Fail on a broken database now, not on the first request.
    Store::open(&state_dir)?;

    let state = web::State {
        config: config.clone(),
        user_header: args.user_header.clone(),
        settings,
        state_dir: state_dir.clone(),
    };
    let every = Duration::from_secs(args.refresh_minutes * 60);
    std::thread::spawn(move || {
        loop {
            let started = Instant::now();
            if let Err(e) = refresh(&config, &libraries, &state_dir) {
                eprintln!("{}", term::clean(&format!("refresh: {e:#}")));
            }
            std::thread::sleep(every.saturating_sub(started.elapsed()));
        }
    });
    serve(args.listen, state)?;
    Ok(ExitCode::SUCCESS)
}

/// One refresh. The forges are built anew each time, so a rotated token is picked up.
fn refresh(config: &Config, libraries: &[Library], state_dir: &Path) -> Result<()> {
    let store = Store::open(state_dir)?;
    for (id, error) in dashboard::refresh(&store, config, libraries, &Forges::new(config))? {
        eprintln!("{}", term::clean(&format!("refresh {}: {error}", id.0)));
    }
    Ok(())
}

fn serve(listen: SocketAddr, state: web::State) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .with_context(|| format!("listening on {listen}"))?;
        println!("listening on http://{}", listener.local_addr()?);
        axum::serve(listener, web::router(state))
            .with_graceful_shutdown(stopped())
            .await?;
        Ok(())
    })
}

/// Ctrl-C or SIGTERM. As PID 1 of a container the process gets no default SIGTERM action.
async fn stopped() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("installing a SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("installing a SIGINT handler");
    std::future::poll_fn(|cx| {
        if term.poll_recv(cx).is_ready() || int.poll_recv(cx).is_ready() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
}
