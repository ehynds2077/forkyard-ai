//! Asks GitHub whether a landed commit has been deployed.
use super::commands::{gh, git};
use anyhow::{Context, Result, bail, ensure};
use forkyard_core::DeploymentMode;
use serde_json::Value;
use std::path::Path;

/// Hosting-provider deployment state for one landed commit.
pub(super) struct DeploymentProbe {
    /// Set while the provider has not finished; the caller polls again later.
    pub waiting: Option<&'static str>,
    pub url: Option<String>,
}

fn github_name(repository: &Path, remote: &str) -> Result<String> {
    let url = git(repository, &["remote", "get-url", remote])?;
    let identity = gh(
        repository,
        &["repo", "view", &url, "--json", "nameWithOwner"],
    )?;
    Ok(identity["nameWithOwner"]
        .as_str()
        .context("GitHub repository could not be identified from the selected remote")?
        .to_owned())
}

/// A commit that was not the head of its push (or landed before a later push)
/// has no workflow run of its own; a run of a later commit that contains it
/// deploys it too. Prefer a successful run, then one still in progress; if
/// every containing run failed, report the newest failure.
fn containing_run(
    repository: &Path,
    name: &str,
    target: &str,
    workflow: &str,
    sha: &str,
) -> Result<Option<Value>> {
    let runs = gh(
        repository,
        &[
            "run",
            "list",
            "--repo",
            name,
            "--workflow",
            workflow,
            "--branch",
            target,
            "--event",
            "push",
            "--json",
            "databaseId,headSha,status,conclusion,url",
            "--limit",
            "30",
        ],
    )?;
    let mut containing = vec![];
    for run in runs.as_array().context("Invalid workflow response")? {
        let Some(head) = run["headSha"].as_str() else {
            continue;
        };
        let comparison = gh(
            repository,
            &["api", &format!("repos/{name}/compare/{sha}...{head}")],
        );
        // "ahead" or "identical": the run's commit contains the landed one.
        if comparison.is_ok_and(|c| matches!(c["status"].as_str(), Some("ahead" | "identical"))) {
            containing.push(run.clone());
        }
    }
    let pick = |pred: &dyn Fn(&Value) -> bool| containing.iter().rev().find(|r| pred(r)).cloned();
    Ok(
        pick(&|r| r["status"] == "completed" && r["conclusion"] == "success")
            .or_else(|| pick(&|r| r["status"] != "completed"))
            .or_else(|| containing.first().cloned()),
    )
}

/// Fails only on a definite unsuccessful result.
pub(super) fn github_deployment_probe(
    repository: &Path,
    remote: &str,
    target: &str,
    mode: DeploymentMode,
    workflow: &str,
    sha: &str,
) -> Result<DeploymentProbe> {
    let name = github_name(repository, remote)?;
    let wait = |step| {
        Ok(DeploymentProbe {
            waiting: Some(step),
            url: None,
        })
    };
    match mode {
        DeploymentMode::GithubActions => {
            let runs = gh(
                repository,
                &[
                    "run",
                    "list",
                    "--repo",
                    &name,
                    "--workflow",
                    workflow,
                    "--commit",
                    sha,
                    "--branch",
                    target,
                    "--event",
                    "push",
                    "--json",
                    "databaseId,headSha,status,conclusion,url",
                    "--limit",
                    "20",
                ],
            )?;
            let exact = runs
                .as_array()
                .context("Invalid workflow response")?
                .iter()
                .find(|r| r["headSha"] == sha)
                .cloned();
            let Some(run) = exact.or(containing_run(repository, &name, target, workflow, sha)?)
            else {
                return wait("Waiting for the deployment workflow for the merged commit");
            };
            let url = run["url"].as_str().map(str::to_owned);
            if run["status"] != "completed" {
                return Ok(DeploymentProbe {
                    waiting: Some("Deployment is running"),
                    url,
                });
            }
            ensure!(
                run["conclusion"] == "success",
                "Deployment workflow did not succeed: {}. Retry or rerun it on GitHub.",
                run["conclusion"]
            );
            Ok(DeploymentProbe { waiting: None, url })
        }
        DeploymentMode::GithubDeployment => {
            let environment: String = workflow
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            let deployments = gh(
                repository,
                &[
                    "api",
                    &format!(
                        "repos/{name}/deployments?sha={sha}&environment={environment}&per_page=100"
                    ),
                ],
            )?;
            let Some(deployment) = deployments
                .as_array()
                .context("Invalid deployment response")?
                .iter()
                .find(|d| d["sha"] == sha && d["environment"] == workflow)
            else {
                return wait("Waiting for the hosting provider's deployment receipt");
            };
            let id = deployment["id"].as_u64().context("Missing deployment ID")?;
            let statuses = gh(
                repository,
                &[
                    "api",
                    &format!("repos/{name}/deployments/{id}/statuses?per_page=100"),
                ],
            )?;
            let Some(status) = statuses
                .as_array()
                .context("Invalid deployment status")?
                .first()
            else {
                return wait("Waiting for deployment status");
            };
            let url = status["log_url"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| status["environment_url"].as_str())
                .map(str::to_owned);
            match status["state"].as_str() {
                Some("success") => Ok(DeploymentProbe { waiting: None, url }),
                Some("queued" | "pending" | "in_progress") => Ok(DeploymentProbe {
                    waiting: Some("Hosting provider is deploying"),
                    url,
                }),
                state => bail!("Hosting provider deployment did not succeed: {state:?}"),
            }
        }
        DeploymentMode::None | DeploymentMode::Command => {
            bail!("Not a hosting-provider deployment mode")
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::merge_queue::steps::commands::GH_MOCK;
    use serde_json::json;

    /// A repository whose remote only needs an address: `gh` is answered here.
    fn repository() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]).unwrap();
        let address = "https://example.invalid/test/repo.git";
        git(root.path(), &["remote", "add", "origin", address]).unwrap();
        root
    }

    fn answer_gh(answer: impl FnMut(&[&str]) -> Result<String> + 'static) {
        GH_MOCK.with(|mock| *mock.borrow_mut() = Some(Box::new(answer)));
    }

    fn probe(root: &Path, mode: DeploymentMode, workflow: &str) -> DeploymentProbe {
        let probe = github_deployment_probe(root, "origin", "main", mode, workflow, "landed");
        probe.unwrap()
    }

    const NAME: &str = r#"{"nameWithOwner":"test/repo"}"#;

    #[test]
    fn hosting_deployment_waits_for_success_in_the_configured_environment() {
        let root = repository();
        let succeeded = std::rc::Rc::new(std::cell::Cell::new(false));
        let state = succeeded.clone();
        answer_gh(move |args| {
            if args[0] == "repo" {
                return Ok(NAME.into());
            }
            if args[1].contains("/statuses") {
                let state = if state.get() {
                    "success"
                } else {
                    "in_progress"
                };
                Ok(json!([{"state": state}]).to_string())
            } else {
                assert!(args[1].contains("environment=production"));
                Ok(json!([{"id":42,"sha":"landed","environment":"production"}]).to_string())
            }
        });
        let ask = || probe(root.path(), DeploymentMode::GithubDeployment, "production");
        assert_eq!(ask().waiting, Some("Hosting provider is deploying"));
        succeeded.set(true);
        assert_eq!(ask().waiting, None);
        GH_MOCK.with(|mock| *mock.borrow_mut() = None);
    }

    #[test]
    fn a_later_run_that_contains_the_landed_commit_counts_as_its_deployment() {
        let root = repository();
        let compared = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let seen = compared.clone();
        answer_gh(move |args| {
            if args[0] == "repo" {
                return Ok(NAME.into());
            }
            if args[0] == "api" {
                seen.borrow_mut().push(args[1].to_string());
                let status = if args[1].ends_with("...later") {
                    "ahead"
                } else {
                    "diverged"
                };
                return Ok(json!({"status": status}).to_string());
            }
            if args.contains(&"--commit") {
                return Ok("[]".into());
            }
            Ok(json!([
                {"headSha":"later","status":"completed","conclusion":"success","url":"https://example.invalid/later"},
                {"headSha":"elsewhere","status":"completed","conclusion":"success"}
            ])
            .to_string())
        });
        let found = probe(root.path(), DeploymentMode::GithubActions, "deploy.yml");
        assert_eq!(
            (found.waiting, found.url.as_deref()),
            (None, Some("https://example.invalid/later"))
        );
        assert!(
            compared
                .borrow()
                .contains(&"repos/test/repo/compare/landed...later".to_string())
        );
        GH_MOCK.with(|mock| *mock.borrow_mut() = None);
    }

    #[test]
    fn deployment_workflow_must_match_the_landed_commit() {
        let root = repository();
        answer_gh(|args| {
            if args[0] == "repo" {
                return Ok(NAME.into());
            }
            Ok(r#"[{"headSha":"unrelated","status":"completed","conclusion":"success"}]"#.into())
        });
        let ask = || probe(root.path(), DeploymentMode::GithubActions, "deploy.yml");
        assert_eq!(
            ask().waiting,
            Some("Waiting for the deployment workflow for the merged commit")
        );
        answer_gh(|args| {
            if args[0] == "repo" {
                return Ok(NAME.into());
            }
            let Some(at) = args.iter().position(|s| *s == "--commit") else {
                return Ok("[]".into());
            };
            let sha = args[at + 1];
            Ok(json!([{"headSha":sha,"status":"completed","conclusion":"success","url":"https://example.invalid/run"}]).to_string())
        });
        let found = ask();
        assert_eq!(
            (found.waiting, found.url.as_deref()),
            (None, Some("https://example.invalid/run"))
        );
        GH_MOCK.with(|mock| *mock.borrow_mut() = None);
    }
}
