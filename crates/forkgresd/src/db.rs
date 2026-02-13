use std::path::Path;

use anyhow::Context;
use forkgres_core::{
    model::{Branch, BranchState, Project, StorageBackend},
    now_epoch_millis,
};
use tokio_rusqlite::Connection;
use uuid::Uuid;

#[derive(Clone)]
pub struct Store {
    conn: Connection,
}

#[derive(Debug, Clone)]
pub struct NewProject {
    pub name: String,
    pub image: String,
    pub storage_backend: StorageBackend,
    pub storage_config: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewBranch {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub parent_branch_id: Option<String>,
    pub state: BranchState,
    pub data_dir: String,
    pub container_name: String,
    pub port: u16,
    pub storage_metadata: Option<String>,
}

impl Store {
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open(path)
            .await
            .with_context(|| format!("failed to open sqlite db at {}", path.display()))?;

        let store = Self { conn };
        store.init_schema().await?;
        Ok(store)
    }

    pub async fn init_schema(&self) -> anyhow::Result<()> {
        self.conn
            .call(|conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute_batch(
                    r#"
                    PRAGMA foreign_keys = ON;

                    CREATE TABLE IF NOT EXISTS projects (
                      id TEXT PRIMARY KEY,
                      name TEXT NOT NULL UNIQUE,
                      image TEXT NOT NULL,
                      storage_backend TEXT NOT NULL DEFAULT 'copy',
                      storage_config TEXT NULL,
                      created_at INTEGER NOT NULL
                    );

                    CREATE TABLE IF NOT EXISTS branches (
                      id TEXT PRIMARY KEY,
                      project_id TEXT NOT NULL,
                      name TEXT NOT NULL,
                      parent_branch_id TEXT NULL,
                      state TEXT NOT NULL,
                      data_dir TEXT NOT NULL,
                      container_name TEXT NOT NULL,
                      port INTEGER NOT NULL,
                      storage_metadata TEXT NULL,
                      created_at INTEGER NOT NULL,
                      UNIQUE(project_id, name),
                      FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE,
                      FOREIGN KEY(parent_branch_id) REFERENCES branches(id) ON DELETE SET NULL
                    );
                "#,
                )?;

                ensure_column(
                    conn,
                    "projects",
                    "storage_backend",
                    "TEXT NOT NULL DEFAULT 'copy'",
                )?;
                ensure_column(conn, "projects", "storage_config", "TEXT NULL")?;
                ensure_column(conn, "branches", "storage_metadata", "TEXT NULL")?;

                Ok(())
            })
            .await
            .context("failed to apply sqlite schema")?;

        Ok(())
    }

    pub async fn list_projects(&self) -> anyhow::Result<Vec<Project>> {
        let projects = self
            .conn
            .call(|conn| -> tokio_rusqlite::rusqlite::Result<Vec<Project>> {
                let mut statement = conn.prepare(
                    "SELECT id, name, image, storage_backend, storage_config, created_at FROM projects ORDER BY created_at DESC",
                )?;

                let rows = statement.query_map([], map_project_row)?;
                rows.collect::<Result<Vec<_>, _>>()
            })
            .await
            .context("failed to list projects")?;

        Ok(projects)
    }

    pub async fn get_project(&self, project_id: &str) -> anyhow::Result<Option<Project>> {
        let project_id = project_id.to_string();
        let project = self
            .conn
            .call(
                move |conn| -> tokio_rusqlite::rusqlite::Result<Option<Project>> {
                    let mut statement = conn.prepare(
                        "SELECT id, name, image, storage_backend, storage_config, created_at FROM projects WHERE id = ?1",
                    )?;

                    let mut rows = statement.query([project_id])?;
                    if let Some(row) = rows.next()? {
                        return Ok(Some(map_project(row)?));
                    }

                    Ok(None)
                },
            )
            .await
            .context("failed to fetch project")?;

        Ok(project)
    }

    pub async fn get_project_by_name(&self, project_name: &str) -> anyhow::Result<Option<Project>> {
        let project_name = project_name.to_string();
        let project = self
            .conn
            .call(
                move |conn| -> tokio_rusqlite::rusqlite::Result<Option<Project>> {
                    let mut statement = conn.prepare(
                        "SELECT id, name, image, storage_backend, storage_config, created_at FROM projects WHERE name = ?1",
                    )?;

                    let mut rows = statement.query([project_name])?;
                    if let Some(row) = rows.next()? {
                        return Ok(Some(map_project(row)?));
                    }

                    Ok(None)
                },
            )
            .await
            .context("failed to fetch project by name")?;

        Ok(project)
    }

    pub async fn create_project(&self, input: NewProject) -> anyhow::Result<Project> {
        let created_at = now_epoch_millis();
        let project = Project {
            id: Uuid::new_v4().to_string(),
            name: input.name,
            image: input.image,
            storage_backend: input.storage_backend,
            storage_config: input.storage_config,
            created_at,
        };

        let project_to_insert = project.clone();
        self.conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute(
                    "INSERT INTO projects(id, name, image, storage_backend, storage_config, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    (
                        project_to_insert.id,
                        project_to_insert.name,
                        project_to_insert.image,
                        project_to_insert.storage_backend.as_str(),
                        project_to_insert.storage_config,
                        project_to_insert.created_at,
                    ),
                )?;
                Ok(())
            })
            .await
            .context("failed to insert project")?;

        Ok(project)
    }

    pub async fn delete_project(&self, project_id: &str) -> anyhow::Result<()> {
        let project_id = project_id.to_string();
        self.conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute("DELETE FROM projects WHERE id = ?1", [project_id])?;
                Ok(())
            })
            .await
            .context("failed to delete project")?;

        Ok(())
    }

    pub async fn next_port(&self) -> anyhow::Result<u16> {
        let max_port = self
            .conn
            .call(|conn| -> tokio_rusqlite::rusqlite::Result<Option<u16>> {
                let mut statement = conn.prepare("SELECT MAX(port) FROM branches")?;
                let value: Option<u16> = statement.query_row([], |row| row.get(0))?;
                Ok(value)
            })
            .await
            .context("failed to compute next branch port")?;

        Ok(max_port
            .map(|value| value.saturating_add(1))
            .unwrap_or(55432))
    }

    pub async fn list_branches(&self, project_id: &str) -> anyhow::Result<Vec<Branch>> {
        let project_id = project_id.to_string();
        let branches = self
            .conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<Vec<Branch>> {
                let mut statement = conn.prepare(
                    r#"
                    SELECT id, project_id, name, parent_branch_id, state, data_dir, container_name, port, storage_metadata, created_at
                    FROM branches
                    WHERE project_id = ?1
                    ORDER BY created_at DESC
                    "#,
                )?;

                let rows = statement.query_map([project_id], map_branch_row)?;
                rows.collect::<Result<Vec<_>, _>>()
            })
            .await
            .context("failed to list branches")?;

        Ok(branches)
    }

    pub async fn list_all_branches(&self) -> anyhow::Result<Vec<Branch>> {
        let branches = self
            .conn
            .call(|conn| -> tokio_rusqlite::rusqlite::Result<Vec<Branch>> {
                let mut statement = conn.prepare(
                    r#"
                    SELECT id, project_id, name, parent_branch_id, state, data_dir, container_name, port, storage_metadata, created_at
                    FROM branches
                    ORDER BY created_at DESC
                    "#,
                )?;

                let rows = statement.query_map([], map_branch_row)?;
                rows.collect::<Result<Vec<_>, _>>()
            })
            .await
            .context("failed to list all branches")?;

        Ok(branches)
    }

    pub async fn get_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> anyhow::Result<Option<Branch>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();

        let branch = self
            .conn
            .call(
                move |conn| -> tokio_rusqlite::rusqlite::Result<Option<Branch>> {
                    let mut statement = conn.prepare(
                        r#"
                        SELECT id, project_id, name, parent_branch_id, state, data_dir, container_name, port, storage_metadata, created_at
                        FROM branches
                        WHERE project_id = ?1 AND id = ?2
                        "#,
                    )?;

                    let mut rows = statement.query((project_id, branch_id))?;
                    if let Some(row) = rows.next()? {
                        return Ok(Some(map_branch_row(row)?));
                    }

                    Ok(None)
                },
            )
            .await
            .context("failed to fetch branch")?;

        Ok(branch)
    }

    pub async fn get_branch_by_name(
        &self,
        project_id: &str,
        branch_name: &str,
    ) -> anyhow::Result<Option<Branch>> {
        let project_id = project_id.to_string();
        let branch_name = branch_name.to_string();

        let branch = self
            .conn
            .call(
                move |conn| -> tokio_rusqlite::rusqlite::Result<Option<Branch>> {
                    let mut statement = conn.prepare(
                        r#"
                        SELECT id, project_id, name, parent_branch_id, state, data_dir, container_name, port, storage_metadata, created_at
                        FROM branches
                        WHERE project_id = ?1 AND name = ?2
                        "#,
                    )?;

                    let mut rows = statement.query((project_id, branch_name))?;
                    if let Some(row) = rows.next()? {
                        return Ok(Some(map_branch_row(row)?));
                    }

                    Ok(None)
                },
            )
            .await
            .context("failed to fetch branch by name")?;

        Ok(branch)
    }

    pub async fn create_branch(&self, input: NewBranch) -> anyhow::Result<Branch> {
        let created_at = now_epoch_millis();
        let branch = Branch {
            id: input.id,
            project_id: input.project_id,
            name: input.name,
            parent_branch_id: input.parent_branch_id,
            state: input.state,
            data_dir: input.data_dir,
            container_name: input.container_name,
            port: input.port,
            storage_metadata: input.storage_metadata,
            created_at,
        };

        let branch_to_insert = branch.clone();
        self.conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute(
                    r#"
                    INSERT INTO branches(
                      id,
                      project_id,
                      name,
                      parent_branch_id,
                      state,
                      data_dir,
                      container_name,
                      port,
                      storage_metadata,
                      created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                    "#,
                    (
                        branch_to_insert.id,
                        branch_to_insert.project_id,
                        branch_to_insert.name,
                        branch_to_insert.parent_branch_id,
                        branch_to_insert.state.as_str(),
                        branch_to_insert.data_dir,
                        branch_to_insert.container_name,
                        branch_to_insert.port,
                        branch_to_insert.storage_metadata,
                        branch_to_insert.created_at,
                    ),
                )?;
                Ok(())
            })
            .await
            .context("failed to insert branch")?;

        Ok(branch)
    }

    pub async fn update_branch_state(
        &self,
        branch_id: &str,
        state: BranchState,
    ) -> anyhow::Result<()> {
        let branch_id = branch_id.to_string();
        self.conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute(
                    "UPDATE branches SET state = ?1 WHERE id = ?2",
                    (state.as_str(), branch_id),
                )?;
                Ok(())
            })
            .await
            .context("failed to update branch state")?;

        Ok(())
    }

    pub async fn update_branch_storage_metadata(
        &self,
        branch_id: &str,
        storage_metadata: Option<String>,
    ) -> anyhow::Result<()> {
        let branch_id = branch_id.to_string();
        self.conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute(
                    "UPDATE branches SET storage_metadata = ?1 WHERE id = ?2",
                    (storage_metadata, branch_id),
                )?;
                Ok(())
            })
            .await
            .context("failed to update branch storage metadata")?;

        Ok(())
    }

    pub async fn delete_branch(&self, branch_id: &str) -> anyhow::Result<()> {
        let branch_id = branch_id.to_string();
        self.conn
            .call(move |conn| -> tokio_rusqlite::rusqlite::Result<()> {
                conn.execute("DELETE FROM branches WHERE id = ?1", [branch_id])?;
                Ok(())
            })
            .await
            .context("failed to delete branch")?;

        Ok(())
    }

    pub async fn counts(&self) -> anyhow::Result<(usize, usize)> {
        let counts = self
            .conn
            .call(|conn| -> tokio_rusqlite::rusqlite::Result<(usize, usize)> {
                let project_count: i64 =
                    conn.query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))?;
                let branch_count: i64 =
                    conn.query_row("SELECT COUNT(*) FROM branches", [], |row| row.get(0))?;

                Ok((project_count as usize, branch_count as usize))
            })
            .await
            .context("failed to query state counts")?;

        Ok(counts)
    }
}

fn map_project_row(
    row: &tokio_rusqlite::rusqlite::Row<'_>,
) -> tokio_rusqlite::rusqlite::Result<Project> {
    map_project(row)
}

fn map_project(
    row: &tokio_rusqlite::rusqlite::Row<'_>,
) -> tokio_rusqlite::rusqlite::Result<Project> {
    let backend_text: String = row.get(3)?;
    let storage_backend = StorageBackend::from_str(&backend_text).unwrap_or(StorageBackend::Copy);

    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        image: row.get(2)?,
        storage_backend,
        storage_config: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn map_branch_row(
    row: &tokio_rusqlite::rusqlite::Row<'_>,
) -> tokio_rusqlite::rusqlite::Result<Branch> {
    let state_text: String = row.get(4)?;
    let state = BranchState::from_str(&state_text).unwrap_or(BranchState::Failed);

    Ok(Branch {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        parent_branch_id: row.get(3)?,
        state,
        data_dir: row.get(5)?,
        container_name: row.get(6)?,
        port: row.get(7)?,
        storage_metadata: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn ensure_column(
    conn: &tokio_rusqlite::rusqlite::Connection,
    table: &str,
    column: &str,
    column_definition: &str,
) -> tokio_rusqlite::rusqlite::Result<()> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut statement = conn.prepare(&pragma)?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    for row in rows {
        if row?.eq_ignore_ascii_case(column) {
            return Ok(());
        }
    }

    let alter = format!("ALTER TABLE {table} ADD COLUMN {column} {column_definition}");
    conn.execute(&alter, [])?;
    Ok(())
}
