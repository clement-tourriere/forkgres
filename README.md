# forkgres

`forkgres` is a local-first PostgreSQL branching control-plane focused on fast developer workflows.

It is designed around:

- single-machine development first,
- Docker-based PostgreSQL runtime for cross-platform compatibility,
- automatic storage backend selection across macOS/Linux.

## Current status

This repository now contains a working local control-plane baseline with:

- `forkgresd`: daemon exposing local HTTP API,
- `forkgres`: CLI client,
- `forkgres-core`: shared API/model contracts,
- SQLite metadata store,
- Docker runtime integration (run/start/stop/remove containers),
- automatic per-project storage backend selection (`zfs` -> `apfs_clone` -> `reflink` -> `copy`),
- Linux ZFS dataset snapshot/clone branch driver,
- branch lifecycle commands (`create`, `list`, `get`, `start`, `stop`, `reset`, `delete`, `connection`),
- project-level operation locking inside daemon,
- startup crash reconciliation between DB branch state and real container state,
- optional JSON output mode for CLI (`--json`).

## Automatic backend selection

When you create a project, `forkgres` auto-selects and persists the best storage backend:

1. `zfs` (Linux, when dataset + permission probe succeeds)
2. `apfs_clone` (macOS APFS clone probe)
3. `reflink` (Linux reflink probe)
4. `copy` fallback

Use `doctor` to see what was detected:

```bash
cargo run --bin forkgres -- doctor
cargo run --bin forkgres -- --json doctor
```

If needed, force ZFS root dataset discovery with:

```bash
export FORKGRES_ZFS_DATASET=tank/forkgres
```

## Quick start

Project names are the primary human-facing identifier and are valid if they match:

- `[a-z0-9][a-z0-9_-]{1,47}`

(`demo`, `my_app`, `team1-db` are valid)

Most branch commands accept either name or id for references, so you can use friendly names in daily workflows.

1. Start daemon:

```bash
cargo run --bin forkgresd -- serve
```

2. Check health:

```bash
cargo run --bin forkgres -- health
```

3. Create and list a project:

```bash
cargo run --bin forkgres -- project create demo --image postgres:17
cargo run --bin forkgres -- project list
```

Delete a project and all its resources:

```bash
cargo run --bin forkgres -- project delete demo
```

This removes all project branches, managed containers, branch data directories, and metadata state.
The CLI asks for confirmation; use `--yes` for non-interactive scripts/CI.

4. Create and list branches for a project:

```bash
cargo run --bin forkgres -- branch create demo main
cargo run --bin forkgres -- branch list demo
```

5. Branch lifecycle operations:

```bash
cargo run --bin forkgres -- branch stop demo main
cargo run --bin forkgres -- branch start demo main
cargo run --bin forkgres -- branch reset demo main
cargo run --bin forkgres -- branch connection demo main
cargo run --bin forkgres -- branch delete demo main
```

6. Create a child branch from another branch:

```bash
cargo run --bin forkgres -- branch create demo feature-x --from main
```

When branching from a running parent, forkgres now pauses/unpauses the parent briefly during clone.
The parent container is not restarted.

7. Use JSON output for scripts/CI:

```bash
cargo run --bin forkgres -- --json status
cargo run --bin forkgres -- --json branch list demo
```

You can also use workspace aliases from `.cargo/config.toml`:

```bash
cargo fgd serve
cargo fg --json doctor
```

## Full Scenario (Schema + Data + Branch Isolation)

This scenario shows the complete workflow:

- create project and `main` branch,
- create schema and seed data on `main`,
- fork `feature-a` from `main`,
- modify branch data,
- verify `main` is untouched.

1) Start daemon:

```bash
cargo run --bin forkgresd -- serve
```

2) Create project + main branch:

```bash
cargo run --bin forkgres -- project create demo --image postgres:17
cargo run --bin forkgres -- branch create demo main
```

3) Connect to `main` and create schema/data:

```bash
MAIN_URI=$(cargo run --bin forkgres -- branch connection demo main)

psql "$MAIN_URI" -c "CREATE TABLE IF NOT EXISTS tasks (id serial PRIMARY KEY, title text NOT NULL, done boolean NOT NULL DEFAULT false);"
psql "$MAIN_URI" -c "INSERT INTO tasks (title, done) VALUES ('setup project', true), ('write docs', false), ('ship v1', false);"
psql "$MAIN_URI" -c "SELECT id, title, done FROM tasks ORDER BY id;"
```

4) Create branch from `main` and verify copied data:

```bash
cargo run --bin forkgres -- branch create demo feature-a --from main

FEATURE_URI=$(cargo run --bin forkgres -- branch connection demo feature-a)
psql "$FEATURE_URI" -c "SELECT id, title, done FROM tasks ORDER BY id;"
```

5) Mutate only `feature-a`:

```bash
psql "$FEATURE_URI" -c "UPDATE tasks SET done = true WHERE title = 'write docs';"
psql "$FEATURE_URI" -c "DELETE FROM tasks WHERE title = 'ship v1';"
psql "$FEATURE_URI" -c "INSERT INTO tasks (title, done) VALUES ('branch-only task', false);"
psql "$FEATURE_URI" -c "SELECT id, title, done FROM tasks ORDER BY id;"
```

6) Verify `main` is unchanged:

```bash
psql "$MAIN_URI" -c "SELECT id, title, done FROM tasks ORDER BY id;"
```

Expected outcome:

- `feature-a` includes branch-only updates/inserts/deletes,
- `main` still contains the original rows.

7) Cleanup:

```bash
cargo run --bin forkgres -- project delete demo
```

If your shell is non-interactive (CI), use:

```bash
cargo run --bin forkgres -- project delete demo --yes
```

## Documentation

- Architecture: `docs/ARCHITECTURE.md`
- Implementation plan: `docs/IMPLEMENTATION_PLAN.md`
- Full SQL walkthrough: `docs/FULL_SQL_EXAMPLE.md`
