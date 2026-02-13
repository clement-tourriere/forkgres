pub mod docker;

use std::{path::PathBuf, time::Duration};

use async_trait::async_trait;
use forkgres_core::api::RuntimeDoctor;

#[derive(Debug, Clone)]
pub struct ReserveBranchSpec {
    pub project_name: String,
    pub branch_id: String,
}

#[derive(Debug, Clone)]
pub struct ReservedBranchRuntime {
    pub container_name: String,
}

#[derive(Debug, Clone)]
pub struct StartBranchSpec {
    pub image: String,
    pub container_name: String,
    pub data_dir: PathBuf,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContainerStatus {
    NotFound,
    Running,
    Paused,
    Exited,
    Other(String),
}

#[async_trait]
pub trait Runtime: Send + Sync {
    async fn doctor(&self) -> RuntimeDoctor;
    async fn reserve_branch(
        &self,
        spec: &ReserveBranchSpec,
    ) -> anyhow::Result<ReservedBranchRuntime>;
    async fn ensure_image(&self, image: &str) -> anyhow::Result<()>;
    async fn container_status(&self, container_name: &str) -> anyhow::Result<ContainerStatus>;
    async fn start_branch(&self, spec: &StartBranchSpec) -> anyhow::Result<()>;
    async fn stop_branch(&self, container_name: &str) -> anyhow::Result<()>;
    async fn pause_branch(&self, container_name: &str) -> anyhow::Result<()>;
    async fn unpause_branch(&self, container_name: &str) -> anyhow::Result<()>;
    async fn remove_branch(&self, container_name: &str) -> anyhow::Result<()>;
    async fn wait_ready(&self, container_name: &str, timeout: Duration) -> anyhow::Result<()>;
}
