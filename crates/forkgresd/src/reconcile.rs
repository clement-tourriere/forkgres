use forkgres_core::model::BranchState;
use tracing::{info, warn};

use crate::{runtime::ContainerStatus, server::AppState};

pub async fn reconcile_branch_states(state: &AppState) -> anyhow::Result<()> {
    let branches = state.store.list_all_branches().await?;

    if branches.is_empty() {
        return Ok(());
    }

    let doctor = state.runtime.doctor().await;
    if !doctor.available {
        warn!(
            detail = %doctor.detail,
            "runtime unavailable at startup; normalizing provisioning branches only"
        );

        for branch in branches {
            if branch.state == BranchState::Provisioning {
                state
                    .store
                    .update_branch_state(&branch.id, BranchState::Stopped)
                    .await?;
            }
        }

        return Ok(());
    }

    let mut changed = 0usize;
    for branch in branches {
        let next_state = match state.runtime.container_status(&branch.container_name).await {
            Ok(ContainerStatus::Running) => BranchState::Running,
            Ok(ContainerStatus::Paused) => {
                match state.runtime.unpause_branch(&branch.container_name).await {
                    Ok(()) => BranchState::Running,
                    Err(err) => {
                        warn!(
                            branch_id = %branch.id,
                            container = %branch.container_name,
                            error = %err,
                            "failed to unpause container during reconciliation"
                        );
                        BranchState::Failed
                    }
                }
            }
            Ok(ContainerStatus::Exited)
            | Ok(ContainerStatus::NotFound)
            | Ok(ContainerStatus::Other(_)) => {
                if tokio::fs::metadata(&branch.data_dir).await.is_ok() {
                    BranchState::Stopped
                } else {
                    BranchState::Failed
                }
            }
            Err(err) => {
                warn!(
                    branch_id = %branch.id,
                    container = %branch.container_name,
                    error = %err,
                    "failed to inspect container while reconciling; leaving state unchanged"
                );
                continue;
            }
        };

        if next_state != branch.state {
            state
                .store
                .update_branch_state(&branch.id, next_state)
                .await?;
            changed += 1;
        }
    }

    info!(changed, "startup reconciliation completed");
    Ok(())
}
