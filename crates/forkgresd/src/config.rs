use std::path::PathBuf;

use anyhow::{anyhow, Context};

#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub state_dir: PathBuf,
    pub db_path: PathBuf,
    pub projects_root: PathBuf,
}

impl ResolvedConfig {
    pub fn load(state_dir_override: Option<PathBuf>) -> anyhow::Result<Self> {
        let state_dir = match state_dir_override {
            Some(path) => path,
            None => default_state_dir()?,
        };

        let state_dir = absolutize(&state_dir)?;

        let db_path = state_dir.join("state.db");
        let projects_root = state_dir.join("projects");

        Ok(Self {
            state_dir,
            db_path,
            projects_root,
        })
    }

    pub async fn ensure_directories(&self) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.state_dir)
            .await
            .with_context(|| format!("failed to create {}", self.state_dir.display()))?;

        tokio::fs::create_dir_all(&self.projects_root)
            .await
            .with_context(|| format!("failed to create {}", self.projects_root.display()))?;

        Ok(())
    }
}

fn absolutize(path: &PathBuf) -> anyhow::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.clone());
    }

    let cwd = std::env::current_dir().context("failed to resolve current directory")?;
    Ok(cwd.join(path))
}

fn default_state_dir() -> anyhow::Result<PathBuf> {
    if let Some(base_dir) = dirs::data_local_dir() {
        return Ok(base_dir.join("forkgres"));
    }

    if let Some(home_dir) = dirs::home_dir() {
        return Ok(home_dir.join(".forkgres"));
    }

    Err(anyhow!(
        "unable to resolve default state dir; pass --state-dir explicitly"
    ))
}
