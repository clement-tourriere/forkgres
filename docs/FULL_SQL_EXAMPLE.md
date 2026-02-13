# Full SQL Example: Branch Isolation

This walkthrough shows branch isolation end-to-end:

1. Create a project and `main` branch
2. Create schema + seed data on `main`
3. Fork `feature-a` from `main`
4. Confirm branch sees copied data
5. Mutate branch data
6. Confirm `main` remains unchanged

## 1) Create project and main branch

```bash
cargo run --bin forkgresd -- serve
```

In another terminal:

```bash
cargo run --bin forkgres -- project create demo --image postgres:17
cargo run --bin forkgres -- branch create demo main
```

## 2) Create schema + seed data on main

Get connection strings:

```bash
MAIN_URI=$(cargo run --bin forkgres -- branch connection demo main)
echo "$MAIN_URI"
```

If your local `psql` client is unavailable, you can run SQL through Docker instead:

```bash
MAIN_CONTAINER=$(cargo run --bin forkgres -- --json branch get demo main | python3 -c 'import json,sys; print(json.load(sys.stdin)["branch"]["container_name"])')
docker exec -it "$MAIN_CONTAINER" psql -U postgres -d postgres -c "SELECT 1"
```

Create a table and seed rows on `main`:

```bash
psql "$MAIN_URI" -c "CREATE TABLE IF NOT EXISTS tasks (id serial PRIMARY KEY, title text NOT NULL, done boolean NOT NULL DEFAULT false);"
psql "$MAIN_URI" -c "INSERT INTO tasks (title, done) VALUES ('setup project', true), ('write docs', false), ('ship v1', false);"
psql "$MAIN_URI" -c "SELECT * FROM tasks ORDER BY id;"
```

## 3) Fork feature branch from main

```bash
cargo run --bin forkgres -- branch create demo feature-a --from main
```

## 4) Verify feature branch contains copied data

```bash
FEATURE_URI=$(cargo run --bin forkgres -- branch connection demo feature-a)
psql "$FEATURE_URI" -c "SELECT * FROM tasks ORDER BY id;"
```

You should see the same 3 rows copied from `main`.

## 5) Mutate only feature branch

```bash
psql "$FEATURE_URI" -c "UPDATE tasks SET done = true WHERE title = 'write docs';"
psql "$FEATURE_URI" -c "DELETE FROM tasks WHERE title = 'ship v1';"
psql "$FEATURE_URI" -c "INSERT INTO tasks (title, done) VALUES ('branch-only task', false);"
psql "$FEATURE_URI" -c "SELECT * FROM tasks ORDER BY id;"
```

## 6) Confirm main is untouched

```bash
psql "$MAIN_URI" -c "SELECT * FROM tasks ORDER BY id;"
```

Expected:

- `feature-a` includes branch-only changes
- `main` still has original rows

## Cleanup

```bash
cargo run --bin forkgres -- branch delete demo feature-a
cargo run --bin forkgres -- branch delete demo main
```

Or remove everything in one shot:

```bash
cargo run --bin forkgres -- project delete demo
```

In non-interactive mode, pass confirmation explicitly:

```bash
cargo run --bin forkgres -- project delete demo --yes
```
