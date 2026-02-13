# forkgres Architecture (local-first, Docker runtime)

## Goals

- Fast local PostgreSQL branching for developers.
- Consistent behavior on macOS and Linux.
- Velo-style developer experience with a clean CLI and API.

## Non-goals for v1

- Multi-user remote control-plane.
- Automatic data merge between branches.
- Distributed branch scheduling.

## High-level components

### `forkgresd` (daemon)

`forkgresd` is the local control-plane process.

Responsibilities:

- persist metadata in SQLite,
- expose local API (`/v1/*`),
- own branch lifecycle operations,
- coordinate runtime + storage drivers.

### `forkgres` (CLI)

`forkgres` is a thin local client over daemon HTTP API.

Responsibilities:

- ergonomic command UX,
- request validation and output formatting,
- scripted/CI-friendly command behavior.

### `forkgres-core`

Shared crate for models and API request/response contracts.

## Data model (SQLite)

### `projects`

- `id` (UUID)
- `name` (unique)
- `image` (Docker image, e.g. `postgres:17`)
- `storage_backend` (`zfs|apfs_clone|reflink|copy`)
- `storage_config` (backend-specific JSON, e.g. ZFS root dataset)
- `created_at`

### `branches`

- `id` (UUID)
- `project_id`
- `name` (unique per project)
- `parent_branch_id` (nullable)
- `state` (`provisioning|stopped|running|failed`)
- `data_dir` (host path)
- `container_name`
- `port`
- `storage_metadata` (backend-specific JSON, e.g. ZFS dataset/snapshot)
- `created_at`

## Runtime abstraction

`Runtime` trait abstracts process/container orchestration.

v1 runtime: Docker.

Planned responsibilities:

- doctor/health diagnostics,
- image check/pull,
- create/start/stop/remove branch containers,
- connection metadata per branch.

## Storage strategy

Branch storage lives on host paths managed by daemon under a state root.

Why host paths instead of Docker volumes:

- APFS CoW clone support on macOS requires host filesystem control,
- easier fallback to reflink/full-copy on Linux,
- deterministic directory-level branch operations.

Implemented storage drivers:

- `zfs` (Linux): dataset snapshot + clone workflow,
- `apfs_clone` (macOS): `cp -c` based APFS clone mode,
- `reflink` (Linux): reflink copy mode,
- `copy`: full copy fallback.

Backend selection is automatic at project creation and persisted per project.

Selection order:

1. `zfs` when detected and permission probe succeeds,
2. `apfs_clone` when APFS clone probe succeeds,
3. `reflink` when reflink probe succeeds,
4. `copy` fallback.

ZFS root dataset discovery:

- explicit override via `FORKGRES_ZFS_DATASET`, or
- inferred from the dataset mounted over the daemon projects root path.

## Branch lifecycle (target design)

`branch create`:

1. lock project,
2. validate parent branch,
3. if parent is running, pause it temporarily,
4. clone parent data dir into child data dir,
5. if parent was running, unpause it,
6. provision child container bound to child data dir,
7. run readiness checks,
8. persist state and return connection info.

`branch reset`:

1. stop child container,
2. delete child data dir,
3. repeat clone from parent,
4. restart container.

`branch delete`:

1. stop/remove container,
2. delete branch data dir,
3. remove metadata.

## Reliability mechanics

- Per-project in-memory locks serialize mutating operations (`create/start/stop/reset/delete`) to avoid race conditions.
- On daemon startup, reconciliation checks each branch against container runtime state and normalizes branch state (`running/stopped/failed`) before serving requests.

## API surface (v1 baseline)

- `GET /v1/health`
- `GET /v1/doctor`
- `GET /v1/status`
- `GET /v1/projects`
- `POST /v1/projects`
- `DELETE /v1/projects/:project_ref`
- `GET /v1/projects/:project_ref/branches`
- `POST /v1/projects/:project_ref/branches`
- `GET /v1/projects/:project_ref/branches/:branch_ref`
- `DELETE /v1/projects/:project_ref/branches/:branch_ref`
- `POST /v1/projects/:project_ref/branches/:branch_ref/start`
- `POST /v1/projects/:project_ref/branches/:branch_ref/stop`
- `POST /v1/projects/:project_ref/branches/:branch_ref/reset`
- `GET /v1/projects/:project_ref/branches/:branch_ref/connection`

Where:

- `project_ref` can be project id or project name,
- `branch_ref` can be branch id or branch name.

Branch creation request body:

- `name`: new branch name,
- `from_branch`: optional source branch ref (id or name),
- `start`: optional bool (defaults to true).

Example:

```json
{
  "name": "feature-a",
  "from_branch": "main",
  "start": true
}
```

Project deletion behavior:

- remove all project branch containers,
- remove all branch data directories/datasets,
- remove project + branch metadata rows.

## Cross-platform notes

- Runtime is Docker-first for parity across macOS and Linux.
- Storage clone behavior is platform-specific behind a storage trait.
- Daemon remains local-only in v1 (loopback bind).
