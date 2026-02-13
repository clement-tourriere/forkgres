use anyhow::{anyhow, Context};
use clap::{Args, Parser, Subcommand};
use forkgres_core::api::{
    BranchConnectionResponse, BranchListResponse, BranchResponse, CreateBranchRequest,
    CreateBranchResponse, CreateProjectRequest, CreateProjectResponse, DeleteResponse,
    DoctorResponse, HealthResponse, ProjectListResponse, StatusResponse,
};
use reqwest::blocking::{Client, Response};

#[derive(Parser, Debug)]
#[command(name = "forkgres")]
#[command(about = "CLI for forkgres local branch control-plane")]
struct Cli {
    #[arg(long, env = "FORKGRES_API", default_value = "http://127.0.0.1:7432")]
    api: String,

    #[arg(long, global = true, default_value_t = false)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Health,
    Doctor,
    Status,
    Project(ProjectArgs),
    Branch(BranchArgs),
}

#[derive(Args, Debug)]
struct ProjectArgs {
    #[command(subcommand)]
    command: ProjectCommand,
}

#[derive(Subcommand, Debug)]
enum ProjectCommand {
    List,
    Create {
        name: String,
        #[arg(long)]
        image: Option<String>,
    },
    Delete {
        project: String,
        #[arg(short = 'y', long = "yes", default_value_t = false)]
        yes: bool,
    },
}

#[derive(Args, Debug)]
struct BranchArgs {
    #[command(subcommand)]
    command: BranchCommand,
}

#[derive(Subcommand, Debug)]
enum BranchCommand {
    List {
        project: String,
    },
    Get {
        project: String,
        branch: String,
    },
    Create {
        project: String,
        name: String,
        #[arg(
            long = "from",
            visible_alias = "parent-branch-id",
            help = "Source branch name or id"
        )]
        from_branch: Option<String>,
        #[arg(long, default_value_t = false)]
        no_start: bool,
    },
    Start {
        project: String,
        branch: String,
    },
    Stop {
        project: String,
        branch: String,
    },
    Reset {
        project: String,
        branch: String,
    },
    Delete {
        project: String,
        branch: String,
    },
    Connection {
        project: String,
        branch: String,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let api = ApiClient::new(cli.api)?;

    match cli.command {
        Command::Health => {
            let response: HealthResponse = api.get("/v1/health")?;
            if cli.json {
                print_json(&response)?;
            } else {
                println!(
                    "status={} daemon_version={}",
                    response.status, response.daemon_version
                );
            }
        }
        Command::Doctor => {
            let response: DoctorResponse = api.get("/v1/doctor")?;
            if cli.json {
                print_json(&response)?;
            } else {
                let version = response
                    .runtime
                    .version
                    .unwrap_or_else(|| "n/a".to_string());
                println!(
                    "runtime={} available={} version={} detail={}",
                    response.runtime.kind,
                    response.runtime.available,
                    version,
                    response.runtime.detail
                );
                if let Some(default_backend) = response.default_storage_backend.as_ref() {
                    println!("storage_default={default_backend}");
                }
                for entry in response.storage {
                    println!(
                        "storage={} available={} selected={} detail={}",
                        entry.kind, entry.available, entry.selected, entry.detail
                    );
                }
            }
        }
        Command::Status => {
            let response: StatusResponse = api.get("/v1/status")?;
            if cli.json {
                print_json(&response)?;
            } else {
                println!(
                    "projects={} branches={}",
                    response.project_count, response.branch_count
                );
            }
        }
        Command::Project(args) => match args.command {
            ProjectCommand::List => {
                let response: ProjectListResponse = api.get("/v1/projects")?;
                if cli.json {
                    print_json(&response)?;
                } else if response.projects.is_empty() {
                    println!("no projects");
                } else {
                    let rows = response
                        .projects
                        .iter()
                        .map(|project| {
                            vec![
                                project.name.clone(),
                                project.id.clone(),
                                project.image.clone(),
                                project.storage_backend.as_str().to_string(),
                                project.created_at.to_string(),
                            ]
                        })
                        .collect::<Vec<_>>();

                    print_table(&["NAME", "ID", "IMAGE", "STORAGE", "CREATED_AT_MS"], &rows);
                }
            }
            ProjectCommand::Create { name, image } => {
                let response: CreateProjectResponse =
                    api.post("/v1/projects", &CreateProjectRequest { name, image })?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    println!(
                        "created project {} ({}) image={} storage={}",
                        response.project.name,
                        response.project.id,
                        response.project.image,
                        response.project.storage_backend.as_str()
                    );
                }
            }
            ProjectCommand::Delete { project, yes } => {
                if !yes {
                    let confirmed = confirm_project_delete(&project)?;
                    if !confirmed {
                        println!("aborted");
                        return Ok(());
                    }
                }

                let route = format!("/v1/projects/{project}");
                let response: DeleteResponse = api.delete(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    println!("deleted project {}: {}", project, response.deleted);
                }
            }
        },
        Command::Branch(args) => match args.command {
            BranchCommand::List { project } => {
                let route = format!("/v1/projects/{project}/branches");
                let response: BranchListResponse = api.get(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else if response.branches.is_empty() {
                    println!("no branches");
                } else {
                    print_branches_table(&response.branches);
                }
            }
            BranchCommand::Get { project, branch } => {
                let route = format!("/v1/projects/{project}/branches/{branch}");
                let response: BranchResponse = api.get(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    print_branches_table(&[response.branch]);
                }
            }
            BranchCommand::Create {
                project,
                name,
                from_branch,
                no_start,
            } => {
                let route = format!("/v1/projects/{project}/branches");
                let response: CreateBranchResponse = api.post(
                    &route,
                    &CreateBranchRequest {
                        name,
                        from_branch,
                        parent_branch_id: None,
                        start: Some(!no_start),
                    },
                )?;

                if cli.json {
                    print_json(&response)?;
                } else {
                    println!(
                        "created branch {} ({}) port={} state={} data_dir={} container={}",
                        response.branch.name,
                        response.branch.id,
                        response.branch.port,
                        response.branch.state.as_str(),
                        response.branch.data_dir,
                        response.branch.container_name
                    );
                }
            }
            BranchCommand::Start { project, branch } => {
                let route = format!("/v1/projects/{project}/branches/{branch}/start");
                let response: BranchResponse = api.post_empty(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    print_branches_table(&[response.branch]);
                }
            }
            BranchCommand::Stop { project, branch } => {
                let route = format!("/v1/projects/{project}/branches/{branch}/stop");
                let response: BranchResponse = api.post_empty(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    print_branches_table(&[response.branch]);
                }
            }
            BranchCommand::Reset { project, branch } => {
                let route = format!("/v1/projects/{project}/branches/{branch}/reset");
                let response: BranchResponse = api.post_empty(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    print_branches_table(&[response.branch]);
                }
            }
            BranchCommand::Delete { project, branch } => {
                let route = format!("/v1/projects/{project}/branches/{branch}");
                let response: DeleteResponse = api.delete(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    println!("deleted={}", response.deleted);
                }
            }
            BranchCommand::Connection { project, branch } => {
                let route = format!("/v1/projects/{project}/branches/{branch}/connection");
                let response: BranchConnectionResponse = api.get(&route)?;
                if cli.json {
                    print_json(&response)?;
                } else {
                    println!("{}", response.uri);
                }
            }
        },
    }

    Ok(())
}

fn print_branches_table(branches: &[forkgres_core::model::Branch]) {
    let id_to_name = branches
        .iter()
        .map(|branch| (branch.id.clone(), branch.name.clone()))
        .collect::<std::collections::HashMap<_, _>>();

    let rows = branches
        .iter()
        .map(|branch| {
            let from = branch
                .parent_branch_id
                .as_ref()
                .map(|parent_id| {
                    id_to_name
                        .get(parent_id)
                        .cloned()
                        .unwrap_or_else(|| parent_id.clone())
                })
                .unwrap_or_else(|| "-".to_string());

            vec![
                branch.name.clone(),
                branch.id.clone(),
                from,
                branch.state.as_str().to_string(),
                branch.port.to_string(),
                branch.container_name.clone(),
            ]
        })
        .collect::<Vec<_>>();

    print_table(&["NAME", "ID", "FROM", "STATE", "PORT", "CONTAINER"], &rows);
}

fn print_table(headers: &[&str], rows: &[Vec<String>]) {
    if rows.is_empty() {
        return;
    }

    let mut widths = headers.iter().map(|value| value.len()).collect::<Vec<_>>();
    for row in rows {
        for (idx, value) in row.iter().enumerate() {
            if let Some(width) = widths.get_mut(idx) {
                *width = (*width).max(value.len());
            }
        }
    }

    let header_line = headers
        .iter()
        .enumerate()
        .map(|(idx, value)| format!("{:width$}", value, width = widths[idx]))
        .collect::<Vec<_>>()
        .join("  ");
    println!("{header_line}");

    let divider = widths
        .iter()
        .map(|width| "-".repeat(*width))
        .collect::<Vec<_>>()
        .join("  ");
    println!("{divider}");

    for row in rows {
        let line = row
            .iter()
            .enumerate()
            .map(|(idx, value)| format!("{:width$}", value, width = widths[idx]))
            .collect::<Vec<_>>()
            .join("  ");
        println!("{line}");
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    let payload = serde_json::to_string_pretty(value).context("failed to serialize JSON output")?;
    println!("{payload}");
    Ok(())
}

fn confirm_project_delete(project: &str) -> anyhow::Result<bool> {
    use std::io::{self, IsTerminal, Write};

    if !io::stdin().is_terminal() {
        return Err(anyhow!(
            "cannot prompt for confirmation in non-interactive mode; pass --yes"
        ));
    }

    print!(
        "Delete project '{}' and all its branches, containers, and data? [y/N]: ",
        project
    );
    io::stdout().flush().context("failed to flush stdout")?;

    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .context("failed to read confirmation input")?;

    let decision = input.trim().to_ascii_lowercase();
    Ok(decision == "y" || decision == "yes")
}

struct ApiClient {
    base_url: String,
    client: Client,
}

impl ApiClient {
    fn new(base_url: String) -> anyhow::Result<Self> {
        let client = Client::builder()
            .build()
            .context("failed to build HTTP client")?;

        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client,
        })
    }

    fn get<T>(&self, path: &str) -> anyhow::Result<T>
    where
        T: serde::de::DeserializeOwned,
    {
        let url = format!("{}{}", self.base_url, path);
        let response = self
            .client
            .get(&url)
            .send()
            .with_context(|| format!("request failed: GET {url}"))?;
        decode_response(response)
    }

    fn post<TReq, TResp>(&self, path: &str, body: &TReq) -> anyhow::Result<TResp>
    where
        TReq: serde::Serialize,
        TResp: serde::de::DeserializeOwned,
    {
        let url = format!("{}{}", self.base_url, path);
        let response = self
            .client
            .post(&url)
            .json(body)
            .send()
            .with_context(|| format!("request failed: POST {url}"))?;
        decode_response(response)
    }

    fn post_empty<T>(&self, path: &str) -> anyhow::Result<T>
    where
        T: serde::de::DeserializeOwned,
    {
        let url = format!("{}{}", self.base_url, path);
        let response = self
            .client
            .post(&url)
            .send()
            .with_context(|| format!("request failed: POST {url}"))?;
        decode_response(response)
    }

    fn delete<T>(&self, path: &str) -> anyhow::Result<T>
    where
        T: serde::de::DeserializeOwned,
    {
        let url = format!("{}{}", self.base_url, path);
        let response = self
            .client
            .delete(&url)
            .send()
            .with_context(|| format!("request failed: DELETE {url}"))?;
        decode_response(response)
    }
}

fn decode_response<T>(response: Response) -> anyhow::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    if response.status().is_success() {
        return response
            .json::<T>()
            .context("failed to decode successful API response");
    }

    let status = response.status();
    let text = response
        .text()
        .unwrap_or_else(|_| "unable to read error body".to_string());
    Err(anyhow!(
        "api request failed: status={} body={}",
        status,
        text
    ))
}
