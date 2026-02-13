use std::{ffi::OsString, time::Duration};

use anyhow::{anyhow, Context};
use async_trait::async_trait;
use tokio::{
    process::Command,
    time::{sleep, Instant},
};

use super::{ContainerStatus, ReserveBranchSpec, ReservedBranchRuntime, Runtime, StartBranchSpec};

const PG_USER: &str = "postgres";
const PG_PASSWORD: &str = "postgres";
const PG_DB: &str = "postgres";
const PGDATA_CONTAINER_PATH: &str = "/var/lib/postgresql/data";

#[derive(Debug, Default)]
pub struct DockerRuntime;

impl DockerRuntime {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Runtime for DockerRuntime {
    async fn doctor(&self) -> forkgres_core::api::RuntimeDoctor {
        match docker_output(["version", "--format", "{{.Server.Version}}"]).await {
            Ok(result) if result.status.success() => {
                let version = String::from_utf8_lossy(&result.stdout).trim().to_owned();
                forkgres_core::api::RuntimeDoctor {
                    kind: "docker".to_string(),
                    available: true,
                    detail: "docker engine reachable".to_string(),
                    version: Some(version),
                }
            }
            Ok(result) => {
                let stderr = String::from_utf8_lossy(&result.stderr).trim().to_owned();
                forkgres_core::api::RuntimeDoctor {
                    kind: "docker".to_string(),
                    available: false,
                    detail: if stderr.is_empty() {
                        "docker command failed".to_string()
                    } else {
                        stderr
                    },
                    version: None,
                }
            }
            Err(err) => forkgres_core::api::RuntimeDoctor {
                kind: "docker".to_string(),
                available: false,
                detail: format!("docker command unavailable: {err}"),
                version: None,
            },
        }
    }

    async fn reserve_branch(
        &self,
        spec: &ReserveBranchSpec,
    ) -> anyhow::Result<ReservedBranchRuntime> {
        let container_name = format!(
            "forkgres-{}-{}",
            sanitize(&spec.project_name),
            short_id(&spec.branch_id)
        );

        Ok(ReservedBranchRuntime { container_name })
    }

    async fn ensure_image(&self, image: &str) -> anyhow::Result<()> {
        let inspect = docker_output(["image", "inspect", image]).await;
        if let Ok(output) = inspect {
            if output.status.success() {
                return Ok(());
            }
        }

        let output = docker_output(["pull", image])
            .await
            .with_context(|| format!("failed to pull docker image '{image}'"))?;

        if output.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(anyhow!("docker pull failed: {stderr}"))
    }

    async fn container_status(&self, container_name: &str) -> anyhow::Result<ContainerStatus> {
        let output = docker_output([
            "container",
            "inspect",
            "--format",
            "{{.State.Status}}",
            container_name,
        ])
        .await
        .with_context(|| format!("failed to inspect container '{container_name}'"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("No such object") || stderr.contains("No such container") {
                return Ok(ContainerStatus::NotFound);
            }

            return Err(anyhow!(
                "docker inspect failed for '{container_name}': {}",
                stderr.trim()
            ));
        }

        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if value == "running" {
            return Ok(ContainerStatus::Running);
        }
        if value == "paused" {
            return Ok(ContainerStatus::Paused);
        }
        if value == "exited" || value == "created" {
            return Ok(ContainerStatus::Exited);
        }

        Ok(ContainerStatus::Other(value))
    }

    async fn start_branch(&self, spec: &StartBranchSpec) -> anyhow::Result<()> {
        self.ensure_image(&spec.image).await?;

        match self.container_status(&spec.container_name).await? {
            ContainerStatus::Running => return Ok(()),
            ContainerStatus::Paused => {
                self.unpause_branch(&spec.container_name).await?;
                return Ok(());
            }
            ContainerStatus::Exited | ContainerStatus::Other(_) => {
                let output = docker_output(["start", &spec.container_name])
                    .await
                    .with_context(|| {
                        format!("failed to start container '{}'", spec.container_name)
                    })?;

                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                    return Err(anyhow!(
                        "docker start failed for '{}': {stderr}",
                        spec.container_name
                    ));
                }

                return Ok(());
            }
            ContainerStatus::NotFound => {}
        }

        let mount = format!("{}:{PGDATA_CONTAINER_PATH}", spec.data_dir.display());
        let port_mapping = format!("{}:5432", spec.port);

        let args = vec![
            OsString::from("run"),
            OsString::from("-d"),
            OsString::from("--name"),
            OsString::from(spec.container_name.clone()),
            OsString::from("-p"),
            OsString::from(port_mapping),
            OsString::from("-e"),
            OsString::from(format!("POSTGRES_USER={PG_USER}")),
            OsString::from("-e"),
            OsString::from(format!("POSTGRES_PASSWORD={PG_PASSWORD}")),
            OsString::from("-e"),
            OsString::from(format!("POSTGRES_DB={PG_DB}")),
            OsString::from("-v"),
            OsString::from(mount),
            OsString::from("--label"),
            OsString::from("forkgres.managed=true"),
            OsString::from(spec.image.clone()),
        ];

        let output = docker_output_os(args)
            .await
            .with_context(|| format!("failed to run container '{}'", spec.container_name))?;

        if output.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(anyhow!(
            "docker run failed for '{}': {stderr}",
            spec.container_name
        ))
    }

    async fn stop_branch(&self, container_name: &str) -> anyhow::Result<()> {
        match self.container_status(container_name).await? {
            ContainerStatus::NotFound => return Ok(()),
            ContainerStatus::Running => {}
            ContainerStatus::Paused => {
                self.unpause_branch(container_name).await?;
            }
            ContainerStatus::Exited | ContainerStatus::Other(_) => return Ok(()),
        }

        let output = docker_output(["stop", "--time", "20", container_name])
            .await
            .with_context(|| format!("failed to stop container '{container_name}'"))?;

        if output.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(anyhow!(
            "docker stop failed for '{container_name}': {stderr}"
        ))
    }

    async fn pause_branch(&self, container_name: &str) -> anyhow::Result<()> {
        match self.container_status(container_name).await? {
            ContainerStatus::Running => {}
            ContainerStatus::Paused => return Ok(()),
            ContainerStatus::Exited | ContainerStatus::Other(_) | ContainerStatus::NotFound => {
                return Ok(())
            }
        }

        let output = docker_output(["pause", container_name])
            .await
            .with_context(|| format!("failed to pause container '{container_name}'"))?;

        if output.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(anyhow!(
            "docker pause failed for '{container_name}': {stderr}"
        ))
    }

    async fn unpause_branch(&self, container_name: &str) -> anyhow::Result<()> {
        match self.container_status(container_name).await? {
            ContainerStatus::Paused => {}
            ContainerStatus::Running => return Ok(()),
            ContainerStatus::Exited | ContainerStatus::Other(_) | ContainerStatus::NotFound => {
                return Ok(())
            }
        }

        let output = docker_output(["unpause", container_name])
            .await
            .with_context(|| format!("failed to unpause container '{container_name}'"))?;

        if output.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(anyhow!(
            "docker unpause failed for '{container_name}': {stderr}"
        ))
    }

    async fn remove_branch(&self, container_name: &str) -> anyhow::Result<()> {
        if matches!(
            self.container_status(container_name).await?,
            ContainerStatus::NotFound
        ) {
            return Ok(());
        }

        let output = docker_output(["rm", "-f", container_name])
            .await
            .with_context(|| format!("failed to remove container '{container_name}'"))?;

        if output.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(anyhow!("docker rm failed for '{container_name}': {stderr}"))
    }

    async fn wait_ready(&self, container_name: &str, timeout: Duration) -> anyhow::Result<()> {
        let deadline = Instant::now() + timeout;

        loop {
            if Instant::now() >= deadline {
                return Err(anyhow!(
                    "timed out waiting for postgres readiness in '{container_name}'"
                ));
            }

            match self.container_status(container_name).await? {
                ContainerStatus::NotFound => {
                    return Err(anyhow!("container '{container_name}' does not exist"));
                }
                ContainerStatus::Running => {
                    let output = docker_output([
                        "exec",
                        container_name,
                        "pg_isready",
                        "-U",
                        PG_USER,
                        "-d",
                        PG_DB,
                    ])
                    .await;

                    if let Ok(result) = output {
                        if result.status.success() {
                            return Ok(());
                        }
                    }
                }
                ContainerStatus::Paused | ContainerStatus::Exited | ContainerStatus::Other(_) => {}
            }

            sleep(Duration::from_millis(500)).await;
        }
    }
}

async fn docker_output<const N: usize>(args: [&str; N]) -> anyhow::Result<std::process::Output> {
    Command::new("docker")
        .args(args)
        .output()
        .await
        .context("failed to execute docker command")
}

async fn docker_output_os(args: Vec<OsString>) -> anyhow::Result<std::process::Output> {
    Command::new("docker")
        .args(args)
        .output()
        .await
        .context("failed to execute docker command")
}

fn sanitize(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            output.push(ch.to_ascii_lowercase());
        } else {
            output.push('-');
        }
    }

    while output.contains("--") {
        output = output.replace("--", "-");
    }

    let trimmed = output.trim_matches('-').to_string();
    if trimmed.is_empty() {
        return "project".to_string();
    }

    trimmed
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}
