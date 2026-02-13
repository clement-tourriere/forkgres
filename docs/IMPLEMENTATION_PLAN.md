# forkgres Implementation Plan

## Phase 0 - Foundation (in progress)

- [x] Rust workspace and crate boundaries.
- [x] Daemon + CLI skeleton.
- [x] Shared API/model contracts.
- [x] SQLite schema and project/branch metadata CRUD baseline.
- [x] Docker doctor check in runtime abstraction.
- [ ] Local daemon process management command (`forkgres daemon`).

## Phase 1 - Branch storage + runtime wiring

- [x] Implement storage abstraction and backend routing.
- [x] Add parent branch concept for main branch root data dir.
- [x] Implement branch create flow with clone + metadata transaction.
- [x] Add container lifecycle operations through Docker runtime.
- [x] Add branch start/stop/delete endpoints and CLI commands.

## Phase 2 - Automatic cross-platform storage

- [x] Persist selected storage backend per project.
- [x] Implement backend auto-selection (`zfs` -> `apfs_clone` -> `reflink` -> `copy`).
- [x] Implement Linux ZFS dataset snapshot/clone branch driver.
- [x] Extend doctor output with storage diagnostics and selected backend.

## Phase 3 - PostgreSQL lifecycle

- [x] Standardize container run config (ports, env, health checks).
- [x] Detect startup readiness and clear error propagation.
- [x] Add connection URI endpoint for branches.
- [x] Add branch reset workflow.

## Phase 4 - Reliability and DX

- [x] Add project-level locking for concurrent operations.
- [x] Add daemon crash-safe reconciliation.
- [ ] Add `doctor` free-space headroom checks.
- [x] Improve CLI formatting and machine-readable output mode.

## Phase 5 - Integrations

- [ ] pgstream-assisted base refresh flow.
- [ ] pgroll wrappers for branch-local schema migrations.

## Acceptance criteria for initial usable release

- Create project and main branch with one command path.
- Create child branch from parent in seconds on APFS.
- Start/stop/reset/delete branch reliably.
- Return deterministic connection details for each branch.
