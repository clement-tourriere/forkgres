use std::{collections::HashSet, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use forkgres_core::{
    api::{
        ApiErrorResponse, BranchConnectionResponse, BranchListResponse, BranchResponse,
        CreateBranchRequest, CreateBranchResponse, CreateProjectRequest, CreateProjectResponse,
        DeleteResponse, DoctorResponse, HealthResponse, ProjectListResponse, StatusResponse,
    },
    model::{Branch, BranchState, Project},
};
use uuid::Uuid;

use crate::{
    config::ResolvedConfig,
    db::{NewBranch, NewProject, Store},
    lock::ProjectLocks,
    runtime::{ContainerStatus, ReserveBranchSpec, Runtime, StartBranchSpec},
    storage::StorageCoordinator,
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_IMAGE: &str = "postgres:17";

#[derive(Clone)]
pub struct AppState {
    pub config: ResolvedConfig,
    pub store: Store,
    pub runtime: Arc<dyn Runtime>,
    pub storage: Arc<StorageCoordinator>,
    pub project_locks: ProjectLocks,
}

pub async fn serve(bind: SocketAddr, state: AppState) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/doctor", get(doctor))
        .route("/v1/status", get(status))
        .route("/v1/projects", get(list_projects).post(create_project))
        .route("/v1/projects/{project_ref}", delete(delete_project))
        .route(
            "/v1/projects/{project_ref}/branches",
            get(list_branches).post(create_branch),
        )
        .route(
            "/v1/projects/{project_ref}/branches/{branch_ref}",
            get(get_branch).delete(delete_branch),
        )
        .route(
            "/v1/projects/{project_ref}/branches/{branch_ref}/start",
            post(start_branch),
        )
        .route(
            "/v1/projects/{project_ref}/branches/{branch_ref}/stop",
            post(stop_branch),
        )
        .route(
            "/v1/projects/{project_ref}/branches/{branch_ref}/reset",
            post(reset_branch),
        )
        .route(
            "/v1/projects/{project_ref}/branches/{branch_ref}/connection",
            get(branch_connection),
        )
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        daemon_version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

async fn doctor(State(state): State<AppState>) -> Json<DoctorResponse> {
    let runtime = state.runtime.doctor().await;
    let storage = state.storage.doctor().await;
    Json(DoctorResponse {
        runtime,
        storage: storage.entries,
        default_storage_backend: Some(storage.default_backend.as_str().to_string()),
    })
}

async fn status(State(state): State<AppState>) -> Result<Json<StatusResponse>, ApiError> {
    let (project_count, branch_count) = state.store.counts().await?;
    Ok(Json(StatusResponse {
        project_count,
        branch_count,
    }))
}

async fn list_projects(
    State(state): State<AppState>,
) -> Result<Json<ProjectListResponse>, ApiError> {
    let projects = state.store.list_projects().await?;
    Ok(Json(ProjectListResponse { projects }))
}

async fn create_project(
    State(state): State<AppState>,
    Json(request): Json<CreateProjectRequest>,
) -> Result<Json<CreateProjectResponse>, ApiError> {
    let project_name = request.name.trim().to_string();
    if project_name.is_empty() {
        return Err(ApiError::bad_request("project name cannot be empty"));
    }
    if !is_valid_project_name(&project_name) {
        return Err(ApiError::bad_request(
            "project name must match [a-z0-9][a-z0-9_-]{1,47}",
        ));
    }

    let image = request
        .image
        .unwrap_or_else(|| DEFAULT_IMAGE.to_string())
        .trim()
        .to_string();

    if image.is_empty() {
        return Err(ApiError::bad_request("image cannot be empty"));
    }

    let storage_selection = state.storage.select_for_new_project().await;

    let project_result = state
        .store
        .create_project(NewProject {
            name: project_name,
            image,
            storage_backend: storage_selection.backend,
            storage_config: storage_selection.config,
        })
        .await;

    let project = match project_result {
        Ok(project) => project,
        Err(err) if is_unique_violation(&err) => {
            return Err(ApiError::conflict("project name already exists"));
        }
        Err(err) => return Err(err.into()),
    };

    Ok(Json(CreateProjectResponse { project }))
}

async fn delete_project(
    State(state): State<AppState>,
    Path(project_ref): Path<String>,
) -> Result<Json<DeleteResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let _project_lock = state.project_locks.acquire(&project.id).await;

    let branches = state.store.list_branches(&project.id).await?;
    for branch in branches {
        state.runtime.remove_branch(&branch.container_name).await?;
        state.storage.delete_branch_data(&project, &branch).await?;
    }

    state.store.delete_project(&project.id).await?;

    let project_root = state.config.projects_root.join(&project.id);
    if tokio::fs::metadata(&project_root).await.is_ok() {
        tokio::fs::remove_dir_all(&project_root)
            .await
            .map_err(|err| {
                ApiError::internal(format!(
                    "failed to remove project directory '{}': {err}",
                    project_root.display()
                ))
            })?;
    }

    Ok(Json(DeleteResponse { deleted: true }))
}

async fn list_branches(
    State(state): State<AppState>,
    Path(project_ref): Path<String>,
) -> Result<Json<BranchListResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let branches = state.store.list_branches(&project.id).await?;
    Ok(Json(BranchListResponse { branches }))
}

async fn get_branch(
    State(state): State<AppState>,
    Path((project_ref, branch_ref)): Path<(String, String)>,
) -> Result<Json<BranchResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;
    Ok(Json(BranchResponse { branch }))
}

async fn create_branch(
    State(state): State<AppState>,
    Path(project_ref): Path<String>,
    Json(request): Json<CreateBranchRequest>,
) -> Result<Json<CreateBranchResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let _project_lock = state.project_locks.acquire(&project.id).await;

    let branch_name = request.name.trim().to_string();
    if branch_name.is_empty() {
        return Err(ApiError::bad_request("branch name cannot be empty"));
    }

    if request.from_branch.is_some() && request.parent_branch_id.is_some() {
        return Err(ApiError::bad_request(
            "use either 'from_branch' or 'parent_branch_id', not both",
        ));
    }

    let parent_ref = request
        .from_branch
        .as_deref()
        .or(request.parent_branch_id.as_deref());
    let parent = resolve_optional_parent_branch(&state, &project.id, parent_ref).await?;

    let branch_id = Uuid::new_v4().to_string();
    let port = pick_available_port(&state).await?;
    let data_dir = state
        .config
        .projects_root
        .join(&project.id)
        .join("branches")
        .join(&branch_id)
        .join("pgdata");

    let storage_metadata = if let Some(parent_branch) = parent.as_ref() {
        let parent_is_running = matches!(
            state
                .runtime
                .container_status(&parent_branch.container_name)
                .await?,
            ContainerStatus::Running
        );

        if parent_is_running {
            state
                .runtime
                .pause_branch(&parent_branch.container_name)
                .await?;
        }

        let clone_result = state
            .storage
            .clone_branch_from_parent(&project, parent_branch, &branch_id, data_dir.as_path())
            .await
            .with_context(|| {
                format!(
                    "failed to clone branch data from '{}'",
                    parent_branch.data_dir
                )
            });

        if parent_is_running {
            let unpause_result = state
                .runtime
                .unpause_branch(&parent_branch.container_name)
                .await;
            if let Err(unpause_err) = unpause_result {
                if let Err(clone_err) = &clone_result {
                    return Err(ApiError::internal(format!(
                        "clone failed ({clone_err}) and parent unpause failed ({unpause_err})"
                    )));
                }

                return Err(ApiError::internal(format!(
                    "failed to unpause parent branch '{}': {unpause_err}",
                    parent_branch.id
                )));
            }
        }

        clone_result?
    } else {
        state
            .storage
            .create_empty_branch(&project, &branch_id, data_dir.as_path())
            .await?
    };

    let reservation = state
        .runtime
        .reserve_branch(&ReserveBranchSpec {
            project_name: project.name.clone(),
            branch_id: branch_id.clone(),
        })
        .await?;

    let create_result = state
        .store
        .create_branch(NewBranch {
            id: branch_id.clone(),
            project_id: project.id.clone(),
            name: branch_name,
            parent_branch_id: parent.as_ref().map(|branch| branch.id.clone()),
            state: BranchState::Stopped,
            data_dir: data_dir.to_string_lossy().to_string(),
            container_name: reservation.container_name,
            port,
            storage_metadata,
        })
        .await;

    let mut branch = match create_result {
        Ok(branch) => branch,
        Err(err) if is_unique_violation(&err) => {
            return Err(ApiError::conflict(
                "branch name already exists in this project",
            ));
        }
        Err(err) => return Err(err.into()),
    };

    let should_start = request.start.unwrap_or(true);
    if should_start {
        state
            .store
            .update_branch_state(&branch.id, BranchState::Provisioning)
            .await?;

        match start_branch_runtime(&state, &project, &branch).await {
            Ok(()) => {
                branch = state
                    .store
                    .get_branch(&project.id, &branch.id)
                    .await?
                    .ok_or_else(|| {
                        ApiError::internal("branch disappeared after startup".to_string())
                    })?;
            }
            Err(err) => {
                state
                    .store
                    .update_branch_state(&branch.id, BranchState::Failed)
                    .await?;
                return Err(err.into());
            }
        }
    }

    Ok(Json(CreateBranchResponse { branch }))
}

async fn start_branch(
    State(state): State<AppState>,
    Path((project_ref, branch_ref)): Path<(String, String)>,
) -> Result<Json<BranchResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let _project_lock = state.project_locks.acquire(&project.id).await;
    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;

    state
        .store
        .update_branch_state(&branch.id, BranchState::Provisioning)
        .await?;

    if let Err(err) = start_branch_runtime(&state, &project, &branch).await {
        state
            .store
            .update_branch_state(&branch.id, BranchState::Failed)
            .await?;
        return Err(err.into());
    }

    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;
    Ok(Json(BranchResponse { branch }))
}

async fn stop_branch(
    State(state): State<AppState>,
    Path((project_ref, branch_ref)): Path<(String, String)>,
) -> Result<Json<BranchResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let _project_lock = state.project_locks.acquire(&project.id).await;
    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;

    state.runtime.stop_branch(&branch.container_name).await?;
    state
        .store
        .update_branch_state(&branch.id, BranchState::Stopped)
        .await?;

    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;
    Ok(Json(BranchResponse { branch }))
}

async fn reset_branch(
    State(state): State<AppState>,
    Path((project_ref, branch_ref)): Path<(String, String)>,
) -> Result<Json<BranchResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let _project_lock = state.project_locks.acquire(&project.id).await;
    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;

    let branch_was_running = matches!(
        state
            .runtime
            .container_status(&branch.container_name)
            .await?,
        ContainerStatus::Running
    );

    if branch_was_running {
        state.runtime.stop_branch(&branch.container_name).await?;
    }

    state
        .store
        .update_branch_state(&branch.id, BranchState::Stopped)
        .await?;

    let refreshed_storage_metadata = if let Some(parent_id) = branch.parent_branch_id.as_ref() {
        let parent = state
            .store
            .get_branch(&project.id, parent_id)
            .await?
            .ok_or_else(|| {
                ApiError::internal(format!("parent branch '{parent_id}' no longer exists"))
            })?;

        let parent_is_running = matches!(
            state
                .runtime
                .container_status(&parent.container_name)
                .await?,
            ContainerStatus::Running
        );

        if parent_is_running {
            state.runtime.pause_branch(&parent.container_name).await?;
        }

        let clone_result = state
            .storage
            .clone_branch_from_parent(
                &project,
                &parent,
                &branch.id,
                PathBuf::from(&branch.data_dir).as_path(),
            )
            .await;

        if parent_is_running {
            let unpause_result = state.runtime.unpause_branch(&parent.container_name).await;
            if let Err(unpause_err) = unpause_result {
                if let Err(clone_err) = &clone_result {
                    return Err(ApiError::internal(format!(
                        "reset clone failed ({clone_err}) and parent unpause failed ({unpause_err})"
                    )));
                }

                return Err(ApiError::internal(format!(
                    "failed to unpause parent branch '{}': {unpause_err}",
                    parent.id
                )));
            }
        }

        clone_result?
    } else {
        state
            .storage
            .create_empty_branch(
                &project,
                &branch.id,
                PathBuf::from(&branch.data_dir).as_path(),
            )
            .await?
    };

    state
        .store
        .update_branch_storage_metadata(&branch.id, refreshed_storage_metadata)
        .await?;

    if branch_was_running {
        if let Err(err) = start_branch_runtime(&state, &project, &branch).await {
            state
                .store
                .update_branch_state(&branch.id, BranchState::Failed)
                .await?;
            return Err(err.into());
        }
    }

    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;
    Ok(Json(BranchResponse { branch }))
}

async fn delete_branch(
    State(state): State<AppState>,
    Path((project_ref, branch_ref)): Path<(String, String)>,
) -> Result<Json<DeleteResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let _project_lock = state.project_locks.acquire(&project.id).await;
    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;

    state.runtime.remove_branch(&branch.container_name).await?;
    state.storage.delete_branch_data(&project, &branch).await?;
    state.store.delete_branch(&branch.id).await?;

    Ok(Json(DeleteResponse { deleted: true }))
}

async fn branch_connection(
    State(state): State<AppState>,
    Path((project_ref, branch_ref)): Path<(String, String)>,
) -> Result<Json<BranchConnectionResponse>, ApiError> {
    let project = get_project_or_404(&state, &project_ref).await?;
    let branch = get_branch_or_404(&state, &project.id, &branch_ref).await?;

    Ok(Json(BranchConnectionResponse {
        uri: connection_uri(branch.port),
    }))
}

fn connection_uri(port: u16) -> String {
    format!("postgresql://postgres:postgres@127.0.0.1:{port}/postgres")
}

async fn start_branch_runtime(
    state: &AppState,
    project: &Project,
    branch: &Branch,
) -> anyhow::Result<()> {
    let spec = StartBranchSpec {
        image: project.image.clone(),
        container_name: branch.container_name.clone(),
        data_dir: PathBuf::from(&branch.data_dir),
        port: branch.port,
    };

    state.runtime.start_branch(&spec).await?;
    state
        .runtime
        .wait_ready(&branch.container_name, STARTUP_TIMEOUT)
        .await?;
    state
        .store
        .update_branch_state(&branch.id, BranchState::Running)
        .await?;

    Ok(())
}

async fn pick_available_port(state: &AppState) -> Result<u16, ApiError> {
    let mut port = state.store.next_port().await?;
    let docker_ports = docker_published_ports().await;

    for _ in 0..1000 {
        if docker_ports.contains(&port) {
            if port == u16::MAX {
                break;
            }
            port = port.saturating_add(1);
            continue;
        }

        if is_port_available(port).await {
            return Ok(port);
        }

        if port == u16::MAX {
            break;
        }
        port = port.saturating_add(1);
    }

    Err(ApiError::internal(
        "failed to find available port for new branch",
    ))
}

async fn is_port_available(port: u16) -> bool {
    if let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        drop(listener);
        return true;
    }

    false
}

async fn docker_published_ports() -> HashSet<u16> {
    let output = tokio::process::Command::new("docker")
        .args(["ps", "--format", "{{.Ports}}"])
        .output()
        .await;

    let Ok(output) = output else {
        return HashSet::new();
    };

    if !output.status.success() {
        return HashSet::new();
    }

    let mut ports = HashSet::new();
    let stdout = String::from_utf8_lossy(&output.stdout);

    for line in stdout.lines() {
        for segment in line.split(',') {
            if let Some(port) = extract_host_port(segment.trim()) {
                ports.insert(port);
            }
        }
    }

    ports
}

fn extract_host_port(segment: &str) -> Option<u16> {
    let host_part = segment.split("->").next()?;
    let candidate = host_part.rsplit(':').next()?;
    let digits = candidate.trim_matches(|ch: char| !ch.is_ascii_digit());
    if digits.is_empty() {
        return None;
    }

    digits.parse::<u16>().ok()
}

async fn get_project_or_404(state: &AppState, project_ref: &str) -> Result<Project, ApiError> {
    if let Some(project) = state.store.get_project(project_ref).await? {
        return Ok(project);
    }

    if let Some(project) = state.store.get_project_by_name(project_ref).await? {
        return Ok(project);
    }

    Err(ApiError::not_found(format!(
        "project '{project_ref}' not found"
    )))
}

async fn get_branch_or_404(
    state: &AppState,
    project_id: &str,
    branch_ref: &str,
) -> Result<Branch, ApiError> {
    if let Some(branch) = state.store.get_branch(project_id, branch_ref).await? {
        return Ok(branch);
    }

    if let Some(branch) = state
        .store
        .get_branch_by_name(project_id, branch_ref)
        .await?
    {
        return Ok(branch);
    }

    Err(ApiError::not_found(format!(
        "branch '{branch_ref}' not found in project"
    )))
}

async fn resolve_optional_parent_branch(
    state: &AppState,
    project_id: &str,
    parent_ref: Option<&str>,
) -> Result<Option<Branch>, ApiError> {
    let Some(parent_ref) = parent_ref else {
        return Ok(None);
    };

    let parent_ref = parent_ref.trim();
    if parent_ref.is_empty() {
        return Err(ApiError::bad_request("from_branch cannot be empty"));
    }

    let parent = get_branch_or_404(state, project_id, parent_ref).await?;
    Ok(Some(parent))
}

fn is_unique_violation(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.to_string().contains("UNIQUE constraint failed"))
}

fn is_valid_project_name(name: &str) -> bool {
    if name.len() < 2 || name.len() > 48 {
        return false;
    }

    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };

    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }

    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(ApiErrorResponse {
            error: self.message,
        });
        (self.status, body).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(value: anyhow::Error) -> Self {
        Self::internal(value.to_string())
    }
}
