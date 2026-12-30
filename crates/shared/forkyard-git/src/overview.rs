//! A commit-distance snapshot of the working folders used by open sessions.
use super::{
    base_remote, git, git_output, git_text, local_base_commit, ref_commit, worktree_cleanup,
};
use anyhow::{Context, Result};
use forkyard_core::{ProjectId, SessionId, SessionStatus, Workspace};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Reference {
    #[default]
    Default,
    Local,
    Remote,
    Session(SessionId, PathBuf),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Distance {
    pub ahead: u64,
    pub behind: u64,
}

fn distance(repository: &Path, tip: &str, reference: &str) -> Result<Distance> {
    if tip == reference {
        return Ok(Distance::default());
    }
    // Both inputs are pinned object IDs. A branch moving mid-scan cannot
    // change the meaning of the remaining comparisons.
    let range = format!("{tip}...{reference}");
    let output = git(
        repository,
        ["rev-list", "--left-right", "--count", &range, "--"],
    )?;
    let (ahead, behind) = output
        .trim()
        .split_once('\t')
        .context("Invalid Git commit counts")?;
    Ok(Distance {
        ahead: ahead.parse()?,
        behind: behind.parse()?,
    })
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Row {
    pub key: Reference,
    pub title: String,
    pub branch: String,
    pub path: PathBuf,
    pub commit: Option<String>,
    pub distance: Option<Distance>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UntrackedFiles {
    pub branch: Option<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Repository {
    /// Opaque selection and fetch key. Shared repositories have one per project.
    pub id: PathBuf,
    /// Every contributing project (including those contributing session worktrees) is inactive.
    #[serde(default)]
    pub inactive: bool,
    pub path: PathBuf,
    pub name: String,
    pub base: String,
    pub remote: Option<String>,
    pub local_vs_remote: Option<Distance>,
    pub reference: Reference,
    pub rows: Vec<Row>,
    /// Non-ignored files, grouped once per physical checkout.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub untracked: BTreeMap<PathBuf, UntrackedFiles>,
    pub issues: Vec<String>,
    /// Set only when this scan attempted a fetch. A missing remote branch may
    /// be valid for an unpublished local base.
    pub fetch_result: Option<Result<(), String>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Unavailable {
    pub session: Option<SessionId>,
    pub name: String,
    pub detail: String,
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Overview {
    pub repositories: Vec<Repository>,
    pub unavailable: Vec<Unavailable>,
}

#[derive(Default)]
struct Folder {
    has_active_project: bool,
    // Project name and the configured base for this folder.
    project: Option<(String, Option<String>)>,
    sessions: Vec<(SessionId, String)>,
}

#[derive(Default)]
struct Group {
    folders: Vec<(PathBuf, Folder)>,
}

fn locate(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let output = git_output(
        path,
        [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ],
    )?;
    if !output.status.success()
        && String::from_utf8_lossy(&output.stderr).contains("not a git repository")
    {
        anyhow::bail!("Folder has no Git repository");
    }
    let output = git_text(output)?;
    // A path can contain newlines. The two records aren't NUL-delimited, so
    // use the independent queries for that rare case.
    let mut lines = output.lines();
    let root = lines.next().context("Missing checkout root")?;
    let common = lines.next().context("Missing Git directory")?;
    if lines.next().is_some() {
        return Ok((
            Path::new(git(path, ["rev-parse", "--show-toplevel"])?.trim_end_matches('\n'))
                .canonicalize()?,
            super::common_dir(path)?,
        ));
    }
    Ok((
        Path::new(root).canonicalize()?,
        Path::new(common).canonicalize()?,
    ))
}

pub fn scan(
    workspace: &Workspace,
    references: &BTreeMap<PathBuf, Reference>,
    fetch: Option<&Path>,
    project_ids: Option<&BTreeSet<ProjectId>>,
) -> Overview {
    let mut overview = Overview::default();
    // Keep the original checkout and session worktrees with the project whose
    // base they compare against, even when the filter hides its sibling.
    let mut seen = BTreeSet::new();
    let shared: BTreeSet<_> = workspace
        .projects
        .iter()
        .filter(|p| p.is_user_project() && !seen.insert(&p.repository))
        .map(|p| &p.repository)
        .collect();
    let mut scoped = BTreeSet::new();
    let mut folders = BTreeMap::<(PathBuf, Option<ProjectId>), Folder>::new();
    let includes = |id: &ProjectId| project_ids.is_none_or(|ids| ids.contains(id));
    let mut inactive_projects = BTreeSet::new();
    for project in workspace.projects.iter().filter(|p| includes(&p.id)) {
        if project.inactive {
            inactive_projects.insert(project.id);
        }
        if !project.is_user_project() {
            continue;
        }
        if shared.contains(&project.repository) {
            scoped.insert(project.id);
        }
        for (index, folder) in project.folders().into_iter().enumerate() {
            let (name, base) = if index == 0 {
                (
                    project.name.clone(),
                    project.base_branch().map(str::to_owned),
                )
            } else {
                (
                    folder
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    folder.target_branch,
                )
            };
            let scope = (index == 0 && scoped.contains(&project.id)).then_some(project.id);
            let entry = folders.entry((folder.path, scope)).or_default();
            entry.has_active_project |= !project.inactive;
            if index == 0 || entry.project.is_none() {
                entry.project = Some((name, base));
            }
        }
    }
    for session in workspace
        .sessions
        .iter()
        .filter(|s| includes(&s.project_id) && !s.is_archived())
    {
        let paths = if session.status == SessionStatus::Provisioning {
            Err(anyhow::anyhow!("Preparing session workspace"))
        } else {
            workspace.working_folders(session.id)
        };
        match paths {
            Ok(paths) => {
                for (index, path) in paths.into_iter().enumerate() {
                    let scope = (index == 0 && scoped.contains(&session.project_id))
                        .then_some(session.project_id);
                    let entry = folders.entry((path, scope)).or_default();
                    entry.has_active_project |= !inactive_projects.contains(&session.project_id);
                    entry.sessions.push((session.id, session.title.clone()));
                }
            }
            Err(error) => overview.unavailable.push(Unavailable {
                session: Some(session.id),
                name: session.title.clone(),
                detail: error.to_string(),
            }),
        }
    }

    let mut groups = BTreeMap::<(PathBuf, Option<ProjectId>), Group>::new();
    for ((path, scope), folder) in folders {
        match locate(&path) {
            Ok((root, id)) => groups
                .entry((id, scope))
                .or_default()
                .folders
                .push((root, folder)),
            Err(error) => {
                let detail = format!("{} · {error:#}", path.display());
                for (id, name) in folder.sessions {
                    overview.unavailable.push(Unavailable {
                        session: Some(id),
                        name,
                        detail: detail.clone(),
                    });
                }
                if let Some((name, Some(_))) = folder.project {
                    overview.unavailable.push(Unavailable {
                        session: None,
                        name,
                        detail,
                    });
                }
            }
        }
    }
    for ((id, scope), group) in groups {
        let key = scope.map_or_else(|| id.clone(), |project| id.join(project.to_string()));
        let requested = references.get(&key).unwrap_or(&Reference::Default);
        let mut repo = group.snapshot(&id, requested, fetch == Some(key.as_path()));
        repo.id = key;
        overview.repositories.push(repo);
    }
    overview.repositories.sort_by_key(|repo| {
        (
            repo.inactive,
            !repo
                .rows
                .iter()
                .any(|r| matches!(r.key, Reference::Session(..))),
            repo.name.clone(),
            repo.path.clone(),
        )
    });
    overview
}

impl Group {
    fn snapshot(self, id: &Path, requested: &Reference, fetch: bool) -> Repository {
        let first = self.folders[0].0.clone();
        let registered = worktree_cleanup::list(&first);
        let mut issues = Vec::new();
        let worktrees = registered.unwrap_or_else(|error| {
            issues.push(format!("{error:#}"));
            Vec::new()
        });
        let primary = worktrees.first();
        let path = primary
            .map(|w| w.path.clone())
            .unwrap_or_else(|| first.clone());
        let project = self.folders.iter().find_map(|(_, f)| f.project.as_ref());
        let name = project.map(|(name, _)| name.clone()).unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let base = project
            .and_then(|(_, base)| base.clone())
            .or_else(|| primary.and_then(|w| w.branch.clone()))
            .unwrap_or_default();
        let mut repo = Repository {
            id: id.to_owned(),
            inactive: !self
                .folders
                .iter()
                .any(|(_, folder)| folder.has_active_project),
            path,
            name,
            base,
            remote: None,
            local_vs_remote: None,
            reference: Reference::Default,
            rows: Vec::new(),
            untracked: BTreeMap::new(),
            issues,
            fetch_result: None,
        };
        if !repo.base.is_empty()
            && let Err(error) = repo.read_base(&first, fetch)
        {
            repo.issues.push(format!("{error:#}"));
        }
        let worktrees: HashMap<_, _> = worktrees
            .into_iter()
            .map(|w| (worktree_cleanup::resolved_path(&w.path), w))
            .collect();
        let mut sessions = Vec::new();
        let mut roots = BTreeSet::new();
        for (root, folder) in self.folders {
            let checkout = worktrees.get(&root);
            for (id, title) in folder.sessions {
                let branch = match checkout {
                    Some(w) => w.branch.clone().unwrap_or_else(|| "Detached HEAD".into()),
                    None => "Checkout unavailable".into(),
                };
                sessions.push(Row {
                    key: Reference::Session(id, root.clone()),
                    title,
                    branch,
                    path: root.clone(),
                    commit: checkout.and_then(|w| w.head.clone()),
                    distance: None,
                });
            }
            roots.insert(root);
        }
        // A local base may be checked out separately from every session.
        if let Some(local) = repo.rows.iter().find(|r| r.key == Reference::Local) {
            for (path, checkout) in &worktrees {
                if checkout.branch.as_ref() == Some(&local.branch)
                    && !roots.contains(path)
                    && locate(path).is_ok_and(|(root, common)| root == *path && common == id)
                {
                    roots.insert(path.clone());
                }
            }
        }
        for root in roots {
            match super::changes::untracked_files(&root) {
                Ok(files) if !files.is_empty() => {
                    let branch = worktrees.get(&root).and_then(|w| w.branch.clone());
                    let files = files.into_iter().map(|p| p.label().into_owned()).collect();
                    repo.untracked
                        .insert(root, UntrackedFiles { branch, files });
                }
                Ok(_) => {}
                Err(error) => repo
                    .issues
                    .push(format!("Untracked files in {} · {error:#}", root.display())),
            }
        }
        sessions.sort_by(|a, b| a.title.cmp(&b.title).then(a.key.cmp(&b.key)));
        sessions.dedup_by(|a, b| a.key == b.key);
        repo.rows.extend(sessions);
        repo.compare(requested, &first);
        repo
    }
}

impl Repository {
    pub fn untracked_count(&self, row: &Row) -> usize {
        match &row.key {
            Reference::Local => self
                .untracked
                .values()
                .filter(|w| w.branch.as_deref() == Some(&row.branch))
                .map(|w| w.files.len())
                .sum(),
            Reference::Session(_, root) => self.untracked.get(root).map_or(0, |w| w.files.len()),
            Reference::Default | Reference::Remote => 0,
        }
    }

    fn read_base(&mut self, root: &Path, fetch: bool) -> Result<()> {
        let mut local = local_base_commit(root, &self.base)?;
        let mut local_name = self.base.clone();
        let remote = base_remote(root, &self.base, local.is_some()).unwrap_or_else(|error| {
            // The local branch remains comparable when its upstream is ambiguous.
            self.issues.push(format!("{error:#}"));
            None
        });
        if let Some(remote) = remote {
            let name = format!("{}/{}", remote.name, remote.branch);
            self.remote = Some(name.clone());
            if fetch {
                self.fetch_result = Some(
                    remote
                        .fetch(root, local.as_deref())
                        .map(|_| ())
                        .map_err(|e| format!("{e:#}")),
                );
            }
            if local.is_none() && self.base == name {
                local_name = remote.branch.clone();
                local = local_base_commit(root, &local_name)?;
            }
            let tracking_ref = format!("refs/remotes/{name}");
            let commit = ref_commit(root, &tracking_ref)?;
            self.rows.push(Row {
                key: Reference::Remote,
                title: "Remote base".into(),
                branch: name,
                path: self.path.clone(),
                commit,
                distance: None,
            });
        }
        self.rows.push(Row {
            key: Reference::Local,
            title: "Local base".into(),
            branch: local_name,
            path: self.path.clone(),
            commit: local,
            distance: None,
        });
        Ok(())
    }

    fn compare(&mut self, requested: &Reference, root: &Path) {
        let tip = |key: &Reference| {
            self.rows
                .iter()
                .find(|r| &r.key == key && r.commit.is_some())
        };
        let local = tip(&Reference::Local);
        let remote = tip(&Reference::Remote);
        let baseline = tip(requested).or(remote).or(local);
        let Some(baseline) = baseline else { return };
        self.reference = baseline.key.clone();
        let reference = baseline.commit.clone().unwrap();
        let mut cache = HashMap::new();
        let mut counts = |tip: &str, reference: &str| {
            let key = (tip.to_owned(), reference.to_owned());
            *cache
                .entry(key)
                .or_insert_with(|| match distance(root, tip, reference) {
                    Ok(d) => Some(d),
                    Err(error) => {
                        self.issues.push(format!("{error:#}"));
                        None
                    }
                })
        };
        if let (Some(local), Some(remote)) = (local, remote) {
            self.local_vs_remote = counts(
                local.commit.as_ref().unwrap(),
                remote.commit.as_ref().unwrap(),
            );
        }
        for row in &mut self.rows {
            if let Some(commit) = &row.commit {
                row.distance = counts(commit, &reference);
            }
        }
    }
}
