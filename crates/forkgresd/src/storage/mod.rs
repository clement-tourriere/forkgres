pub mod local;
pub mod zfs;

use std::path::{Path, PathBuf};

use anyhow::anyhow;
use forkgres_core::{
    api::StorageDoctor,
    model::{Branch, Project, StorageBackend},
};
use serde::{Deserialize, Serialize};

use crate::config::ResolvedConfig;

#[derive(Debug, Clone)]
pub struct StorageSelection {
    pub backend: StorageBackend,
    pub config: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DoctorReport {
    pub entries: Vec<StorageDoctor>,
    pub default_backend: StorageBackend,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZfsProjectConfig {
    pub root_dataset: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZfsBranchMetadata {
    pub dataset: String,
    pub origin_snapshot: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StorageCoordinator {
    config: ResolvedConfig,
    local: local::LocalDriver,
    zfs: zfs::ZfsDriver,
}

impl StorageCoordinator {
    pub fn new(config: ResolvedConfig) -> Self {
        Self {
            local: local::LocalDriver::new(),
            zfs: zfs::ZfsDriver::new(),
            config,
        }
    }

    pub async fn doctor(&self) -> DoctorReport {
        let zfs_report = self.zfs.detect(&self.config.projects_root).await;
        let apfs_report = self.local.detect_apfs(&self.config.projects_root).await;
        let reflink_report = self.local.detect_reflink(&self.config.projects_root).await;

        let default_backend = if zfs_report.available {
            StorageBackend::Zfs
        } else if apfs_report.available {
            StorageBackend::ApfsClone
        } else if reflink_report.available {
            StorageBackend::Reflink
        } else {
            StorageBackend::Copy
        };

        let entries = vec![
            StorageDoctor {
                kind: StorageBackend::Zfs.as_str().to_string(),
                available: zfs_report.available,
                detail: zfs_report.detail,
                selected: default_backend == StorageBackend::Zfs,
            },
            StorageDoctor {
                kind: StorageBackend::ApfsClone.as_str().to_string(),
                available: apfs_report.available,
                detail: apfs_report.detail,
                selected: default_backend == StorageBackend::ApfsClone,
            },
            StorageDoctor {
                kind: StorageBackend::Reflink.as_str().to_string(),
                available: reflink_report.available,
                detail: reflink_report.detail,
                selected: default_backend == StorageBackend::Reflink,
            },
            StorageDoctor {
                kind: StorageBackend::Copy.as_str().to_string(),
                available: true,
                detail: "portable full copy fallback".to_string(),
                selected: default_backend == StorageBackend::Copy,
            },
        ];

        DoctorReport {
            entries,
            default_backend,
        }
    }

    pub async fn select_for_new_project(&self) -> StorageSelection {
        let report = self.doctor().await;

        match report.default_backend {
            StorageBackend::Zfs => {
                let zfs_report = self.zfs.detect(&self.config.projects_root).await;
                if let Some(root_dataset) = zfs_report.root_dataset {
                    let config = ZfsProjectConfig { root_dataset };
                    return StorageSelection {
                        backend: StorageBackend::Zfs,
                        config: Some(
                            serde_json::to_string(&config).unwrap_or_else(|_| "{}".to_string()),
                        ),
                    };
                }

                StorageSelection {
                    backend: StorageBackend::Copy,
                    config: None,
                }
            }
            StorageBackend::ApfsClone => StorageSelection {
                backend: StorageBackend::ApfsClone,
                config: None,
            },
            StorageBackend::Reflink => StorageSelection {
                backend: StorageBackend::Reflink,
                config: None,
            },
            StorageBackend::Copy => StorageSelection {
                backend: StorageBackend::Copy,
                config: None,
            },
        }
    }

    pub async fn create_empty_branch(
        &self,
        project: &Project,
        branch_id: &str,
        data_dir: &Path,
    ) -> anyhow::Result<Option<String>> {
        match project.storage_backend {
            StorageBackend::Zfs => {
                let config = parse_zfs_config(project)?;
                self.zfs
                    .create_empty(project, &config, branch_id, data_dir)
                    .await
            }
            StorageBackend::ApfsClone => {
                self.local
                    .prepare_empty(data_dir, local::LocalMode::ApfsClone)
                    .await?;
                Ok(None)
            }
            StorageBackend::Reflink => {
                self.local
                    .prepare_empty(data_dir, local::LocalMode::Reflink)
                    .await?;
                Ok(None)
            }
            StorageBackend::Copy => {
                self.local
                    .prepare_empty(data_dir, local::LocalMode::Copy)
                    .await?;
                Ok(None)
            }
        }
    }

    pub async fn clone_branch_from_parent(
        &self,
        project: &Project,
        parent: &Branch,
        child_branch_id: &str,
        child_data_dir: &Path,
    ) -> anyhow::Result<Option<String>> {
        match project.storage_backend {
            StorageBackend::Zfs => {
                let config = parse_zfs_config(project)?;
                self.zfs
                    .clone_from_parent(project, &config, parent, child_branch_id, child_data_dir)
                    .await
            }
            StorageBackend::ApfsClone => {
                self.local
                    .clone_dir(
                        PathBuf::from(&parent.data_dir).as_path(),
                        child_data_dir,
                        local::LocalMode::ApfsClone,
                    )
                    .await?;
                Ok(None)
            }
            StorageBackend::Reflink => {
                self.local
                    .clone_dir(
                        PathBuf::from(&parent.data_dir).as_path(),
                        child_data_dir,
                        local::LocalMode::Reflink,
                    )
                    .await?;
                Ok(None)
            }
            StorageBackend::Copy => {
                self.local
                    .clone_dir(
                        PathBuf::from(&parent.data_dir).as_path(),
                        child_data_dir,
                        local::LocalMode::Copy,
                    )
                    .await?;
                Ok(None)
            }
        }
    }

    pub async fn delete_branch_data(
        &self,
        project: &Project,
        branch: &Branch,
    ) -> anyhow::Result<()> {
        match project.storage_backend {
            StorageBackend::Zfs => {
                let config = parse_zfs_config(project)?;
                self.zfs.delete_branch(project, &config, branch).await
            }
            StorageBackend::ApfsClone | StorageBackend::Reflink | StorageBackend::Copy => {
                self.local
                    .remove_dir(PathBuf::from(&branch.data_dir).as_path())
                    .await
            }
        }
    }
}

fn parse_zfs_config(project: &Project) -> anyhow::Result<ZfsProjectConfig> {
    let Some(raw) = project.storage_config.as_ref() else {
        return Err(anyhow!(
            "project '{}' missing zfs storage config",
            project.id
        ));
    };

    serde_json::from_str::<ZfsProjectConfig>(raw).map_err(|err| {
        anyhow!(
            "invalid zfs storage config for project '{}': {err}",
            project.id
        )
    })
}
