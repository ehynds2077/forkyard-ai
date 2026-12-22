//! `forkyard merge-queue show|configure|status|enqueue`: read and change a
//! project's merge-queue settings from a shell, follow the queue, and let a
//! worker agent submit its work.

mod status;

use anyhow::{Context, Result, bail, ensure};
use forkyard_core::{DeploymentMode, MergeAgentSettings, Project, Provider, Workspace};
use forkyard_protocol::backend::{
    Command, Endpoint, MECHANICAL_MERGE_QUEUE_CAPABILITY, Snapshot, connection,
};
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage:
  forkyard merge-queue show [PROJECT] [--data-dir PATH]
  forkyard merge-queue configure [PROJECT] [--target BRANCH] [--check CMD]
                               [--deployment none|github-actions|github-deployment|command]
                               [--workflow NAME] [--deploy CMD] [--verify CMD]
                               [--agent AGENT] [--model MODEL] [--effort EFFORT]
                               [--data-dir PATH]
  forkyard merge-queue status [PROJECT] [--item ID] [--mine] [--all] [--watch [--timeout SECS]] [--data-dir PATH]
  forkyard merge-queue enqueue [--summary TEXT]

PROJECT is a project name, id or repository path. Without it, the project is the
repository containing the current directory (agent worktrees included). Omitted
options keep their current values; pass an empty string to clear one.

--target sets the branch the project's primary repository lands on: a local
branch, or one already fetched from its remote (for example main). Sessions
that already exist land there too. It is refused while items are queued,
blocked or in progress, since each was submitted for the earlier branch.

--agent, --model and --effort choose the agent that repairs a merge when the
session that submitted it is gone. AGENT is an agent's name as `show` prints it.
MODEL and EFFORT are that agent's own names for them; an empty one leaves the
agent's default, and changing the agent clears both unless they are given.

`status` lists queued items and recent results. --item narrows it to one item
(an id prefix, as printed in brackets), --mine to the calling agent session's
items, --all lists every past result. --watch prints each change to merge,
check, publish and deploy progress until the watched items ship (exit 0) or
block (exit 1). With --timeout it stops after SECS and exits 2 if work is still
in progress; run it again to keep watching. Agents watch their own submissions
with `status --watch --mine` after `enqueue`; a block seen this way is not sent
to the session again as a message.

`enqueue` submits the calling session's committed work. Run it from the agent's
shell inside a Forkyard worker session; it uses that session's credentials.";

#[derive(Default)]
struct Options {
    project: Option<String>,
    data_dir: Option<PathBuf>,
    target: Option<String>,
    check: Option<String>,
    deployment: Option<DeploymentMode>,
    workflow: Option<String>,
    deploy: Option<String>,
    verify: Option<String>,
    agent: Option<Provider>,
    model: Option<String>,
    effort: Option<String>,
    item: Option<String>,
    mine: bool,
    all: bool,
    watch: bool,
    timeout: Option<std::time::Duration>,
}

pub fn handle_cli(arguments: &[String]) -> Result<bool> {
    if arguments.first().is_none_or(|s| s != "merge-queue") {
        return Ok(false);
    }
    let action = arguments.get(1).map(String::as_str);
    if matches!(action, None | Some("help" | "--help" | "-h")) {
        println!("{USAGE}");
        return Ok(true);
    }
    if action == Some("enqueue") {
        enqueue(&arguments[2..])?;
        return Ok(true);
    }
    let options = parse(&arguments[2..])?;
    let root = match &options.data_dir {
        Some(root) => root.clone(),
        None => crate::shared::paths::data_root()?,
    };
    let endpoint =
        connection::read_endpoint(&root).context("No backend is running for this workspace")?;
    ensure!(
        endpoint
            .capabilities
            .iter()
            .any(|c| c == MECHANICAL_MERGE_QUEUE_CAPABILITY),
        "The running backend predates the mechanical merge queue; update Forkyard first"
    );
    let workspace = read_workspace(&endpoint)?;
    ensure!(
        action == Some("status")
            || !(options.mine
                || options.all
                || options.watch
                || options.item.is_some()
                || options.timeout.is_some()),
        "--item, --mine, --all, --watch and --timeout are for `status`\n\n{USAGE}"
    );
    if action == Some("status") {
        ensure!(
            !options.changes(),
            "`status` does not change settings\n\n{USAGE}"
        );
        // An item or the caller's own session identifies the work; otherwise
        // show the project's queue, as the dialog does.
        let project = if options.item.is_none() && !options.mine || options.project.is_some() {
            Some(resolve(&workspace.projects, options.project.as_deref())?.id)
        } else {
            None
        };
        let session = if options.mine {
            Some(
                std::env::var("FORKYARD_SESSION_ID")
                    .ok()
                    .and_then(|id| id.parse().ok())
                    .context("--mine runs inside a Forkyard agent session")?,
            )
        } else {
            None
        };
        let filter = status::Filter {
            project,
            item: options.item.clone(),
            session,
        };
        if options.watch {
            ensure!(
                options.timeout.is_none() || options.watch,
                "--timeout is for --watch\n\n{USAGE}"
            );
            let mut first = Some(workspace);
            let outcome = status::watch(
                || match first.take() {
                    Some(workspace) => Ok(workspace),
                    // A deploy restarts the backend on a new port: look it up again.
                    None => Ok(read_workspace(&connection::read_endpoint(&root)?)?),
                },
                &filter,
                status::POLL,
                options.timeout,
            )?;
            return finish_watch(outcome);
        }
        status::print(&workspace, &filter, options.all)?;
        return Ok(true);
    }
    let project = resolve(&workspace.projects, options.project.as_deref())?;
    match action {
        Some("show") => {
            ensure!(
                !options.changes(),
                "`show` takes only PROJECT and --data-dir\n\n{USAGE}"
            );
            print(project, &project.merge_agent);
        }
        Some("configure") => {
            ensure!(options.changes(), "Nothing to change\n\n{USAGE}");
            let mut project = project.clone();
            // The target first: saving a check command can switch the queue on.
            if let Some(target) = &options.target {
                request(
                    &endpoint,
                    Command::MergeTarget {
                        project: project.id,
                        branch: target.clone(),
                    },
                )?;
                project.target_branch = target.trim().to_owned();
            }
            if options.changes_settings() {
                project.merge_agent = options.apply(project.merge_agent.clone());
                request(
                    &endpoint,
                    Command::ConfigureMergeAgent {
                        project: project.id,
                        settings: project.merge_agent.clone(),
                    },
                )?;
            }
            print(&project, &project.merge_agent);
        }
        _ => bail!("Unknown merge-queue action\n\n{USAGE}"),
    }
    Ok(true)
}

/// Exit codes: 0 shipped, 1 blocked (or any error), 2 timed out still in progress.
fn finish_watch(outcome: status::Outcome) -> Result<bool> {
    match outcome {
        status::Outcome::Done => Ok(true),
        status::Outcome::TimedOut => {
            println!("Still in progress. Run the same command again to keep watching.");
            std::process::exit(2);
        }
        status::Outcome::Blocked(ids) => {
            // Inside an agent session, the agent has now seen its own blocks;
            // tell the queue so it does not repeat them as a message.
            if let (Ok(address), Ok(token)) = (
                std::env::var("FORKYARD_CONTROL_ADDR"),
                std::env::var("FORKYARD_CONTROL_TOKEN"),
            ) {
                for id in &ids {
                    let _ = forkyard_protocol::tools::control_request(
                        &address,
                        &token,
                        "acknowledge_merge_block",
                        serde_json::json!({ "id": id }),
                    );
                }
            }
            let ids = ids
                .iter()
                .map(|id| id.to_string().chars().take(8).collect::<String>())
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "Blocked: {ids}. Merge the latest target, fix, commit, enqueue again and watch again; or retry it from the Merge queue dialog."
            )
        }
    }
}

/// Submits through the session's control channel, the same path and
/// authorization the `enqueue_merge` agent tool uses.
fn enqueue(arguments: &[String]) -> Result<()> {
    let mut summary = String::new();
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--summary" | "-m" => {
                summary = iter
                    .next()
                    .cloned()
                    .with_context(|| format!("{argument} needs a value\n\n{USAGE}"))?
            }
            other => bail!("Unknown option {other}\n\n{USAGE}"),
        }
    }
    let (Ok(address), Ok(token)) = (
        std::env::var("FORKYARD_CONTROL_ADDR"),
        std::env::var("FORKYARD_CONTROL_TOKEN"),
    ) else {
        bail!(
            "`forkyard merge-queue enqueue` runs inside a Forkyard worker session. \
             Outside one, use Add to merge queue in the session's menu."
        );
    };
    let result = forkyard_protocol::tools::control_request(
        &address,
        &token,
        "enqueue_merge",
        serde_json::json!({ "summary": summary }),
    )
    .context("Could not submit to the merge queue")?;
    println!("{}", enqueue_message(&result));
    Ok(())
}

fn enqueue_message(result: &serde_json::Value) -> String {
    let id = result["id"].as_str().unwrap_or("?");
    let status = result["status"].as_str().unwrap_or("queued");
    let mut message = if result["already_submitted"].as_bool() == Some(true) {
        format!("Already in the merge queue ({id}, {status})")
    } else {
        format!("Queued for merge ({id}, {status})")
    };
    let replaced = result["replaced"].as_array().map_or(0, Vec::len);
    if replaced > 0 {
        message.push_str(&format!("\nReplaces {replaced} earlier submission(s)"));
    }
    for key in ["detail", "warning", "instruction"] {
        if let Some(text) = result[key].as_str().filter(|t| !t.is_empty()) {
            message.push_str(&format!("\n{text}"));
        }
    }
    message
}

fn read_workspace(endpoint: &Endpoint) -> Result<Workspace> {
    let snapshot: Snapshot = serde_json::from_value(
        request(
            endpoint,
            Command::Watch {
                sessions: vec![],
                terminals: vec![],
                workspace: None,
            },
        )
        .context("Read workspace")?,
    )?;
    snapshot
        .workspace
        .context("The backend did not send its workspace")
}

fn request(endpoint: &Endpoint, command: Command) -> Result<serde_json::Value> {
    connection::exchange(
        endpoint,
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        command,
    )?
    .result
    .map_err(anyhow::Error::msg)
}

fn parse(arguments: &[String]) -> Result<Options> {
    let mut options = Options::default();
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        let mut value = || {
            iter.next()
                .cloned()
                .with_context(|| format!("{argument} needs a value\n\n{USAGE}"))
        };
        match argument.as_str() {
            "--data-dir" => options.data_dir = Some(PathBuf::from(value()?)),
            "--target" => options.target = Some(value()?),
            "--check" => options.check = Some(value()?),
            "--deployment" => options.deployment = Some(deployment(&value()?)?),
            "--workflow" => options.workflow = Some(value()?),
            "--deploy" => options.deploy = Some(value()?),
            "--verify" => options.verify = Some(value()?),
            "--agent" => options.agent = Some(agent(&value()?)?),
            "--model" => options.model = Some(value()?),
            "--effort" => options.effort = Some(value()?),
            "--item" => options.item = Some(value()?),
            "--mine" => options.mine = true,
            "--all" => options.all = true,
            "--watch" | "-w" => options.watch = true,
            "--timeout" => {
                let text = value()?;
                let seconds: u64 = text
                    .parse()
                    .with_context(|| format!("--timeout takes seconds, not {text:?}"))?;
                options.timeout = Some(std::time::Duration::from_secs(seconds));
            }
            flag if flag.starts_with("--") => bail!("Unknown option {flag}\n\n{USAGE}"),
            project => {
                ensure!(
                    options.project.is_none(),
                    "Only one PROJECT may be given\n\n{USAGE}"
                );
                options.project = Some(project.into());
            }
        }
    }
    Ok(options)
}

fn deployment(value: &str) -> Result<DeploymentMode> {
    Ok(match value.replace('_', "-").as_str() {
        "none" => DeploymentMode::None,
        "github-actions" => DeploymentMode::GithubActions,
        "github-deployment" => DeploymentMode::GithubDeployment,
        "command" => DeploymentMode::Command,
        other => bail!(
            "Unknown deployment {other:?}; use none, github-actions, github-deployment or command"
        ),
    })
}

/// The name an agent is saved and sent under: "codex", "claude".
fn agent_name(provider: Provider) -> String {
    serde_json::to_value(provider)
        .ok()
        .and_then(|name| name.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn agent(value: &str) -> Result<Provider> {
    let wanted = value.trim().to_lowercase();
    let known = forkyard_agents::adapters()
        .iter()
        .map(|adapter| adapter.provider())
        .collect::<Vec<_>>();
    known
        .iter()
        .copied()
        .find(|provider| agent_name(*provider) == wanted)
        .with_context(|| {
            let names = known
                .iter()
                .map(|provider| agent_name(*provider))
                .collect::<Vec<_>>()
                .join(", ");
            format!("Unknown agent {value:?}; use one of {names}")
        })
}

fn deployment_name(mode: &DeploymentMode) -> &'static str {
    match mode {
        DeploymentMode::None => "none",
        DeploymentMode::GithubActions => "github-actions",
        DeploymentMode::GithubDeployment => "github-deployment",
        DeploymentMode::Command => "command",
    }
}

impl Options {
    fn changes(&self) -> bool {
        self.target.is_some() || self.changes_settings()
    }

    fn changes_settings(&self) -> bool {
        self.check.is_some()
            || self.deployment.is_some()
            || self.workflow.is_some()
            || self.deploy.is_some()
            || self.verify.is_some()
            || self.agent.is_some()
            || self.model.is_some()
            || self.effort.is_some()
    }

    fn apply(&self, mut settings: MergeAgentSettings) -> MergeAgentSettings {
        let set = |field: &mut String, value: &Option<String>| {
            if let Some(value) = value {
                *field = value.trim().to_string();
            }
        };
        set(&mut settings.check_command, &self.check);
        set(&mut settings.workflow, &self.workflow);
        set(&mut settings.deploy_command, &self.deploy);
        set(&mut settings.verify_command, &self.verify);
        // A model and effort are one agent's names for them.
        if let Some(agent) = self.agent.filter(|agent| *agent != settings.provider) {
            settings.provider = agent;
            settings.model.clear();
            settings.reasoning_effort.clear();
        }
        set(&mut settings.model, &self.model);
        set(&mut settings.reasoning_effort, &self.effort);
        if let Some(mode) = &self.deployment {
            settings.deployment = *mode;
        }
        settings
    }
}

/// Match by id, exact name, case-insensitive name, then repository path. With
/// no selector, use the repository that contains the current directory.
fn resolve<'a>(projects: &'a [Project], selector: Option<&str>) -> Result<&'a Project> {
    let candidates = projects
        .iter()
        .filter(|p| !p.manager && !p.miscellaneous)
        .collect::<Vec<_>>();
    let by_path = |path: &Path| {
        let path = path.canonicalize().ok()?;
        candidates
            .iter()
            .copied()
            .find(|p| p.repository.canonicalize().is_ok_and(|r| r == path))
    };
    let names = || {
        candidates
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let Some(selector) = selector else {
        let repository = current_repository()
            .context("Name a PROJECT, or run this inside one of its checkouts")?;
        return by_path(&repository).with_context(|| {
            format!(
                "{} is not a Forkyard project. Projects: {}",
                repository.display(),
                names()
            )
        });
    };
    if let Some(project) = candidates.iter().find(|p| p.id.to_string() == selector) {
        return Ok(project);
    }
    for exact in [true, false] {
        let matches = candidates
            .iter()
            .filter(|p| {
                if exact {
                    p.name == selector
                } else {
                    p.name.eq_ignore_ascii_case(selector)
                }
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [project] => return Ok(project),
            [] => {}
            _ => bail!("Several projects are named {selector:?}; use the id or repository path"),
        }
    }
    by_path(Path::new(selector))
        .with_context(|| format!("No project matches {selector:?}. Projects: {}", names()))
}

/// The primary repository for the current directory, so an agent worktree
/// resolves to the project it was created from.
fn current_repository() -> Result<PathBuf> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .context("Run git")?;
    ensure!(output.status.success(), "Not inside a git repository");
    let common = PathBuf::from(String::from_utf8(output.stdout)?.trim());
    Ok(if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().unwrap_or(&common).to_path_buf()
    } else {
        common
    })
}

fn print(project: &Project, settings: &MergeAgentSettings) {
    let show = |value: &str| {
        if value.is_empty() {
            "(not set)".to_string()
        } else {
            value.to_string()
        }
    };
    println!("{} ({})", project.name, project.repository.display());
    println!("  target branch: {}", project.target_branch);
    println!("  check:         {}", show(&settings.check_command));
    println!("  deployment:    {}", deployment_name(&settings.deployment));
    match settings.deployment {
        DeploymentMode::GithubActions | DeploymentMode::GithubDeployment => {
            println!("  workflow:      {}", show(&settings.workflow))
        }
        DeploymentMode::Command => {
            println!("  deploy:        {}", show(&settings.deploy_command));
            println!("  verify:        {}", show(&settings.verify_command));
        }
        DeploymentMode::None => {}
    }
    let or_default = |value: &str| {
        if value.is_empty() {
            "default".to_string()
        } else {
            value.to_string()
        }
    };
    println!(
        "  repair agent:  {} (model {}, effort {})",
        agent_name(settings.provider),
        or_default(&settings.model),
        or_default(&settings.reasoning_effort)
    );
    if let Err(problem) = settings.ready() {
        println!("  not ready:     {problem}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_reports_the_queue_reply() {
        let queued = serde_json::json!({"id":"abc","status":"queued","replaced":["x"],"warning":"Set a check command","instruction":"End this turn."});
        assert_eq!(
            enqueue_message(&queued),
            "Queued for merge (abc, queued)\nReplaces 1 earlier submission(s)\nSet a check command\nEnd this turn."
        );
        let again = serde_json::json!({"id":"abc","status":"checking","detail":null,"already_submitted":true});
        assert_eq!(
            enqueue_message(&again),
            "Already in the merge queue (abc, checking)"
        );
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_and_applies_only_given_options() {
        let options = parse(&args(&[
            "dreamjob",
            "--check",
            " yarn test ",
            "--deployment",
            "github_actions",
            "--workflow",
            "Deploy",
        ]))
        .unwrap();
        assert_eq!(options.project.as_deref(), Some("dreamjob"));
        let before = MergeAgentSettings {
            verify_command: "keep me".into(),
            ..Default::default()
        };
        let after = options.apply(before);
        assert_eq!(after.check_command, "yarn test");
        assert_eq!(after.deployment, DeploymentMode::GithubActions);
        assert_eq!(after.workflow, "Deploy");
        assert_eq!(after.verify_command, "keep me");
    }

    #[test]
    fn a_target_alone_is_a_change_but_not_a_settings_change() {
        let options = parse(&args(&["site", "--target", "main"])).unwrap();
        assert_eq!(options.target.as_deref(), Some("main"));
        assert!(options.changes());
        assert!(!options.changes_settings());
        assert!(parse(&args(&["--target"])).is_err());
    }

    #[test]
    fn changing_the_repair_agent_drops_the_other_agents_model() {
        let before = MergeAgentSettings {
            model: "one".into(),
            reasoning_effort: "high".into(),
            ..Default::default()
        };
        let other = forkyard_agents::adapters()
            .iter()
            .map(|adapter| adapter.provider())
            .find(|provider| *provider != before.provider)
            .unwrap();
        let apply = |arguments: &[&str]| parse(&args(arguments)).unwrap().apply(before.clone());
        let changed = apply(&["--agent", &agent_name(other)]);
        assert_eq!(
            (changed.provider, changed.model.as_str(), changed.options()),
            (other, "", None)
        );
        assert_eq!(apply(&["--agent", &agent_name(before.provider)]), before);
        let both = apply(&["--agent", &agent_name(other), "--model", "two"]);
        assert_eq!((both.provider, both.model.as_str()), (other, "two"));
        let error = parse(&args(&["--agent", "nobody"])).err().unwrap();
        assert!(error.to_string().contains(&agent_name(other)), "{error}");
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&args(&["--check"])).is_err());
        assert!(parse(&args(&["--bogus", "x"])).is_err());
        assert!(parse(&args(&["a", "b"])).is_err());
        assert!(parse(&args(&["--deployment", "ftp"])).is_err());
    }
}
