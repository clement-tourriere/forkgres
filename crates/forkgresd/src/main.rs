mod config;
mod db;
mod lock;
mod reconcile;
mod runtime;
mod server;
mod storage;

use std::{net::SocketAddr, sync::Arc};

use anyhow::Context;
use clap::{Parser, Subcommand};
use config::ResolvedConfig;
use db::Store;
use lock::ProjectLocks;
use reconcile::reconcile_branch_states;
use runtime::docker::DockerRuntime;
use server::AppState;
use storage::StorageCoordinator;
use tracing::info;

#[derive(Parser, Debug)]
#[command(name = "forkgresd")]
#[command(about = "Local control-plane daemon for forkgres")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Serve {
        #[arg(long, env = "FORKGRES_BIND", default_value = "127.0.0.1:7432")]
        bind: SocketAddr,

        #[arg(long, env = "FORKGRES_STATE_DIR")]
        state_dir: Option<std::path::PathBuf>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "forkgresd=info,axum=info".into()),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Command::Serve { bind, state_dir } => serve(bind, state_dir).await,
    }
}

async fn serve(bind: SocketAddr, state_dir: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    let config = ResolvedConfig::load(state_dir)?;
    config
        .ensure_directories()
        .await
        .context("failed to create state directories")?;

    let store = Store::open(&config.db_path)
        .await
        .context("failed to initialize SQLite state store")?;

    let runtime = Arc::new(DockerRuntime::new());
    let storage = Arc::new(StorageCoordinator::new(config.clone()));
    let app_state = AppState {
        config: config.clone(),
        store,
        runtime,
        storage,
        project_locks: ProjectLocks::default(),
    };

    reconcile_branch_states(&app_state)
        .await
        .context("failed during startup branch reconciliation")?;

    info!(
        bind = %bind,
        state_dir = %config.state_dir.display(),
        "forkgresd listening"
    );

    server::serve(bind, app_state).await
}
