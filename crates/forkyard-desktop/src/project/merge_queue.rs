pub(super) mod tab;

use crate::{
    project::branch_picker::BranchPicker,
    session::{
        form::{agent_menu, form_header},
        model_picker::{ModelLoader, ModelPicker},
    },
    shared::{controller::Controller, theme},
};
use eframe::egui::{self, Color32, RichText};
use forkyard_core::{
    DeploymentMode, IntegrationJob, IntegrationStatus, MergeAgentSettings, MergeWork, Project,
    ProjectId,
};
use std::path::PathBuf;

/// Closed items shown under Recent before "Show all".
const RECENT: usize = 5;

pub struct MergeQueueDialog {
    pub project: ProjectId,
    pub settings: MergeAgentSettings,
    pub show_all_history: bool,
    /// The target branch being edited. Empty when the project's folder has no Git branch.
    target: String,
    repository: PathBuf,
    branches: BranchPicker,
    /// The repair agent's model and effort; saved into `settings` with the rest.
    models: ModelPicker,
}

impl MergeQueueDialog {
    pub fn new(project: &Project) -> Self {
        let settings = project.merge_agent.clone();
        Self {
            project: project.id,
            models: ModelPicker::default().with_choice(settings.provider, settings.options()),
            settings,
            show_all_history: false,
            target: project.target_branch.clone(),
            repository: project.repository.clone(),
            branches: Default::default(),
        }
    }

    /// Offer the models and effort levels the repair agent's CLI reports.
    pub fn with_models(mut self, loader: ModelLoader) -> Self {
        self.models =
            ModelPicker::new(loader).with_choice(self.settings.provider, self.settings.options());
        self
    }
}

enum Action {
    Retry(forkyard_core::IntegrationId),
    Remove(forkyard_core::IntegrationId),
}

fn deployment_label(mode: DeploymentMode) -> &'static str {
    match mode {
        DeploymentMode::None => "None (landing is the release)",
        DeploymentMode::GithubActions => "GitHub Actions run",
        DeploymentMode::GithubDeployment => "GitHub deployment",
        DeploymentMode::Command => "Deploy command",
    }
}

fn status(status: IntegrationStatus) -> (&'static str, Color32) {
    match status {
        IntegrationStatus::Landed => ("Shipped", theme::live()),
        IntegrationStatus::Queued => ("Queued", theme::subtle()),
        IntegrationStatus::Blocked => ("Blocked", theme::wait()),
        IntegrationStatus::Superseded => ("Replaced", theme::subtle()),
        IntegrationStatus::Resolving => ("Repairing", theme::wait()),
        IntegrationStatus::Checking => ("Checking", theme::accent()),
        IntegrationStatus::ReadyToLand => ("Publishing", theme::accent()),
        IntegrationStatus::Preparing => ("Merging", theme::accent()),
    }
}

fn short(sha: &str) -> String {
    sha.chars().take(8).collect()
}

/// One line describing what the queue will do, so settings need not be opened.
fn summary(settings: &MergeAgentSettings) -> String {
    let deploy = match settings.deployment {
        DeploymentMode::None => "No deploy step".to_string(),
        DeploymentMode::GithubActions => format!("Deploys via Actions “{}”", settings.workflow),
        DeploymentMode::GithubDeployment => {
            format!("Deploys to environment “{}”", settings.workflow)
        }
        DeploymentMode::Command => "Deploys with a command, then verifies".to_string(),
    };
    format!("{deploy} · Check: {}", settings.check_command.trim())
}

/// "origin/main" for the project's queue: its target with the remote that the
/// newest item submitted for that target resolved. Items for an earlier target
/// are skipped, so the heading follows a change at once.
fn target_label(jobs: &[&IntegrationJob], target: &str) -> String {
    jobs.iter()
        .rev()
        .filter_map(|j| j.merge.as_ref()?.sources.first())
        .find_map(|s| {
            let full = s
                .remote
                .as_ref()
                .map_or_else(|| s.target.clone(), |r| format!("{r}/{}", s.target));
            let current = target.is_empty()
                || s.local_branch.as_deref() == Some(target)
                || s.target == target
                || full == target;
            current.then_some(full)
        })
        .unwrap_or_else(|| target.to_string())
}

fn section(ui: &mut egui::Ui, title: &str, count: usize) {
    ui.add_space(10.);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong());
        ui.label(RichText::new(count.to_string()).color(theme::subtle()));
    });
    ui.add_space(2.);
}

impl MergeQueueDialog {
    pub fn show(&mut self, ctx: &egui::Context, controller: &mut Controller) -> bool {
        let project = self.project;
        let mut close = false;
        let mut action = None;
        let mut save = false;
        if !self.target.is_empty() {
            self.branches.set_repository(&self.repository, ctx);
        }
        let modal = theme::modal(ctx, "project_merge_queue").show(ctx, |ui| {
            ui.set_width(560.0_f32.min((ctx.content_rect().width() - 64.).max(200.)));
            form_header(ui, "Merge queue");
            let workspace = &controller.workspace;
            let Some(p) = workspace.projects.iter().find(|p| p.id == project) else {
                close = true;
                return;
            };
            let jobs = workspace.merge_queue(project).collect::<Vec<_>>();
            ui.label(
                RichText::new(format!(
                    "{} → {}",
                    p.name,
                    target_label(&jobs, &p.target_branch)
                ))
                .color(theme::subtle()),
            );
            let ready = p.merge_agent.ready();
            match &ready {
                Ok(()) => {
                    let text = summary(&p.merge_agent);
                    ui.add(
                        egui::Label::new(RichText::new(&text).small().color(theme::subtle()))
                            .truncate(),
                    )
                    .on_hover_text(text);
                }
                Err(error) => {
                    ui.add(
                        egui::Label::new(RichText::new(format!("{error:#}")).color(theme::wait()))
                            .wrap(),
                    );
                }
            }
            let title = |job: &IntegrationJob| {
                workspace
                    .session(job.session_id)
                    .map_or("Session", |s| s.title.as_str())
                    .to_string()
            };
            // Queue order is insertion order; history reads newest first.
            let open = jobs
                .iter()
                .filter(|j| !j.status.is_closed())
                .collect::<Vec<_>>();
            let closed = jobs
                .iter()
                .rev()
                .filter(|j| j.status.is_closed())
                .collect::<Vec<_>>();
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 300.).max(160.))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if jobs.is_empty() {
                        ui.add_space(10.);
                        ui.label(RichText::new("Nothing queued yet").strong());
                        ui.label(
                            RichText::new(
                                "Agents submit committed work here; it lands on the target after your check passes.",
                            )
                            .color(theme::subtle()),
                        );
                    }
                    if !open.is_empty() {
                        section(ui, "Queue", open.len());
                        let warning = ready.as_ref().err().map(|e| format!("{e:#}"));
                        for job in &open {
                            if let Some(a) = open_item(ui, job, &title(job), warning.as_deref()) {
                                action = Some(a);
                            }
                        }
                    }
                    if !closed.is_empty() {
                        section(ui, "Recent", closed.len());
                        let shown = if self.show_all_history {
                            closed.len()
                        } else {
                            RECENT
                        };
                        for job in closed.iter().take(shown) {
                            closed_item(ui, job, &title(job));
                        }
                        if closed.len() > RECENT
                            && ui
                                .link(if self.show_all_history {
                                    "Show fewer".to_string()
                                } else {
                                    format!("Show all {}", closed.len())
                                })
                                .clicked()
                        {
                            self.show_all_history = !self.show_all_history;
                        }
                    }
                    ui.add_space(8.);
                    ui.separator();
                    egui::CollapsingHeader::new("Queue settings")
                        .id_salt(("merge_queue_settings", project))
                        .default_open(ready.is_err())
                        .show(ui, |ui| {
                            save = self.settings_form(ui);
                        });
                });
            ui.add_space(8.);
            close |= ui.button("Close").clicked();
        });
        if save {
            let target = self.target.trim();
            let changed = !target.is_empty()
                && controller
                    .workspace
                    .projects
                    .iter()
                    .any(|p| p.id == project && p.target_branch != target);
            // The target first: saving a check command can switch the queue on.
            let result = if changed {
                controller.set_merge_target(project, target)
            } else {
                Ok(())
            }
            .and_then(|()| controller.configure_merge_agent(project, self.settings.clone()));
            match result {
                Ok(()) => close = true,
                Err(error) => controller.notice = Some(format!("{error:#}")),
            }
        }
        let result = match action {
            Some(Action::Retry(id)) => controller.retry_merge(id),
            Some(Action::Remove(id)) => controller.dismiss_merge(id),
            None => Ok(()),
        };
        if let Err(error) = result {
            controller.notice = Some(format!("{error:#}"));
        }
        close || modal.should_close()
    }

    /// Returns true when Save was clicked.
    fn settings_form(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.target.is_empty() {
            ui.label("Target branch");
            ui.push_id("merge_target", |ui| {
                self.branches.show(ui, &mut self.target, &[])
            });
            ui.weak("Queued work lands here, including work from sessions that already exist. It can change only while nothing is queued.");
            ui.add_space(6.);
        }
        ui.label("Check command (required)");
        ui.add(
            egui::TextEdit::singleline(&mut self.settings.check_command)
                .desired_width(f32::INFINITY)
                .font(egui::TextStyle::Monospace)
                .hint_text("e.g. yarn check && yarn test"),
        );
        ui.weak("Runs in the merged result before anything is published. Must not commit.");
        ui.add_space(6.);
        egui::ComboBox::from_label("Deployment")
            .selected_text(deployment_label(self.settings.deployment))
            .show_ui(ui, |ui| {
                for mode in [
                    DeploymentMode::None,
                    DeploymentMode::GithubActions,
                    DeploymentMode::GithubDeployment,
                    DeploymentMode::Command,
                ] {
                    ui.selectable_value(
                        &mut self.settings.deployment,
                        mode,
                        deployment_label(mode),
                    );
                }
            });
        let field = |ui: &mut egui::Ui, label: &str, value: &mut String| {
            ui.label(label);
            ui.add(
                egui::TextEdit::singleline(value)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
        };
        match self.settings.deployment {
            DeploymentMode::None => {}
            DeploymentMode::GithubActions => {
                field(ui, "Workflow name", &mut self.settings.workflow)
            }
            DeploymentMode::GithubDeployment => {
                field(ui, "Environment", &mut self.settings.workflow)
            }
            DeploymentMode::Command => {
                field(ui, "Deploy command", &mut self.settings.deploy_command);
                field(ui, "Verify command", &mut self.settings.verify_command);
                ui.weak("Both run from a clean checkout of the landed commit ($FORKYARD_DEPLOY_COMMIT). Verification is retried; the deploy command never repeats automatically.");
            }
        }
        ui.add_space(6.);
        ui.label("Repair agent (only when the source session is gone)");
        agent_menu(ui, "merge_repair_agent", &mut self.settings.provider);
        self.models.set_provider(self.settings.provider, ui.ctx());
        if self.models.offered() {
            self.models.show(ui);
        }
        ui.add_space(6.);
        let save = ui.add(theme::primary("Save settings")).clicked();
        if save {
            let options = self
                .models
                .options(self.settings.provider)
                .unwrap_or_default();
            self.settings.model = options.model.unwrap_or_default();
            self.settings.reasoning_effort = options.reasoning_effort.unwrap_or_default();
        }
        save
    }
}

/// A queued, running or blocked item: status, what it is waiting on, actions.
fn open_item(
    ui: &mut egui::Ui,
    job: &IntegrationJob,
    title: &str,
    shown_above: Option<&str>,
) -> Option<Action> {
    let work = job.merge.as_ref()?;
    let (label, color) = status(job.status);
    let mut action = None;
    egui::Frame::new()
        .fill(theme::canvas())
        .stroke(egui::Stroke::new(1.0, theme::edge()))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                if job.status.is_active() {
                    theme::working_indicator_colored(ui, color);
                } else {
                    theme::dot(ui, color);
                }
                ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                theme::badge(ui, label, color);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if matches!(
                        job.status,
                        IntegrationStatus::Blocked | IntegrationStatus::Queued
                    ) && ui
                        .small_button("Remove")
                        .on_hover_text("Take this item out of the queue without landing it")
                        .clicked()
                    {
                        action = Some(Action::Remove(job.id));
                    }
                    if job.status == IntegrationStatus::Blocked
                        && ui.small_button("Retry").clicked()
                    {
                        action = Some(Action::Retry(job.id));
                    }
                    ui.label(
                        RichText::new(commits(work))
                            .monospace()
                            .small()
                            .color(theme::subtle()),
                    );
                });
            });
            let detail = job
                .last_error
                .as_deref()
                .filter(|_| job.status == IntegrationStatus::Blocked)
                .map(|e| (e, theme::wait()))
                .or_else(|| {
                    (!work.step.is_empty() && Some(work.step.as_str()) != shown_above)
                        .then_some((work.step.as_str(), theme::subtle()))
                })
                .or_else(|| {
                    job.last_error
                        .as_deref()
                        .or(work.result.as_deref())
                        .map(|d| (d, theme::subtle()))
                });
            if let Some((text, color)) = detail {
                long_text(ui, job.id, text, color);
            }
        });
    ui.add_space(6.);
    action
}

/// A shipped or replaced item on one line.
fn closed_item(ui: &mut egui::Ui, job: &IntegrationJob, title: &str) {
    let Some(work) = &job.merge else { return };
    let (label, color) = status(job.status);
    let replaced = job.status == IntegrationStatus::Superseded;
    let response = ui
        .horizontal(|ui| {
            theme::dot(ui, color);
            let text = RichText::new(title);
            ui.add(
                egui::Label::new(if replaced {
                    text.color(theme::subtle())
                } else {
                    text
                })
                .truncate(),
            );
            theme::badge(ui, label, color);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(url) = work.progress.iter().find_map(|p| p.deployment_url.as_ref()) {
                    ui.hyperlink_to(
                        RichText::new("Deployment").small().color(theme::accent()),
                        url,
                    );
                }
                ui.label(
                    RichText::new(closed_commits(work))
                        .monospace()
                        .small()
                        .color(theme::subtle()),
                );
            });
        })
        .response;
    if let Some(detail) = job.last_error.as_deref().or(work.result.as_deref()) {
        response.on_hover_text(detail);
    }
}

/// Characters of item detail shown before "Show more".
const DETAIL_PREVIEW: usize = 220;

/// Wrapped detail text, cut to a short preview with a toggle when long.
fn long_text(ui: &mut egui::Ui, id: forkyard_core::IntegrationId, text: &str, color: Color32) {
    let key = egui::Id::unique(("merge_detail_expanded", id));
    let expanded = ui.data(|d| d.get_temp::<bool>(key).unwrap_or(false));
    let long = text.chars().count() > DETAIL_PREVIEW;
    let shown = if long && !expanded {
        let cut: String = text.chars().take(DETAIL_PREVIEW).collect();
        format!("{}…", cut.trim_end())
    } else {
        text.to_string()
    };
    ui.add(egui::Label::new(RichText::new(shown).color(color)).wrap());
    if long
        && ui
            .link(RichText::new(if expanded { "Show less" } else { "Show more" }).small())
            .clicked()
    {
        ui.data_mut(|d| d.insert_temp(key, !expanded));
    }
}

fn closed_commits(work: &MergeWork) -> String {
    let landed = work
        .progress
        .iter()
        .filter_map(|p| p.landed.as_deref())
        .map(short)
        .collect::<Vec<_>>();
    if landed.is_empty() {
        commits(work)
    } else {
        landed.join(" ")
    }
}

fn commits(work: &MergeWork) -> String {
    work.sources
        .iter()
        .map(|s| short(&s.commit))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::MergeSource;

    fn item(remote: Option<&str>, target: &str, local_branch: Option<&str>) -> IntegrationJob {
        IntegrationJob {
            id: uuid::Uuid::new_v4(),
            project_id: uuid::Uuid::new_v4(),
            session_id: uuid::Uuid::new_v4(),
            source_commit: "abc".into(),
            status: IntegrationStatus::Landed,
            last_error: None,
            merge: Some(MergeWork {
                sources: vec![MergeSource {
                    repository: "/repo".into(),
                    remote: remote.map(str::to_owned),
                    target: target.into(),
                    commit: "abc".into(),
                    local_branch: local_branch.map(str::to_owned),
                }],
                summary: String::new(),
                state_since: 0,
                agent: None,
                result: None,
                progress: vec![],
                policy: None,
                step: String::new(),
                repair: None,
                repair_attempts: 0,
                next_poll: 0,
            }),
        }
    }

    #[test]
    fn tab_counts_pending_submissions_in_this_project_only() {
        use IntegrationStatus::*;
        let mut ws = forkyard_core::Workspace::default();
        let project = uuid::Uuid::new_v4();
        let mut other = item(None, "main", None);
        other.status = Queued;
        let mut legacy = other.clone();
        legacy.project_id = project;
        legacy.merge = None;
        ws.integrations.extend([other, legacy]);
        for status in [Landed, Superseded, Queued, Blocked, Checking] {
            let mut job = item(None, "main", None);
            job.project_id = project;
            job.status = status;
            ws.integrations.push(job);
        }
        assert_eq!(ws.pending_merges(project), 3);
        ws.integrations.last_mut().unwrap().status = Landed;
        assert_eq!(ws.pending_merges(project), 2);
        ws.integrations
            .retain(|j| j.status.is_closed() || j.project_id != project || j.merge.is_none());
        assert_eq!(ws.pending_merges(project), 0);
    }

    #[test]
    fn tab_renders_the_claimed_policy_and_survives_older_jobs() {
        use forkyard_core::{MergeProgress, Workspace};
        let mut ws = Workspace::default();
        let id = ws
            .add_project("Test", std::env::temp_dir(), "main")
            .unwrap();
        let mut job = item(Some("origin"), "main", None);
        job.project_id = id;
        job.status = IntegrationStatus::ReadyToLand;
        let mut saved = serde_json::to_value(&job).unwrap();
        saved["merge"]
            .as_object_mut()
            .unwrap()
            .remove("state_since");
        let old: IntegrationJob = serde_json::from_value(saved).unwrap();
        assert_eq!(old.merge.unwrap().state_since, 0);
        let work = job.merge.as_mut().unwrap();
        work.policy = Some(MergeAgentSettings {
            check_command: "cargo test".into(),
            deployment: DeploymentMode::Command,
            ..Default::default()
        });
        work.progress.push(MergeProgress::default());
        ws.integrations.push(job);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |ws: &Workspace| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 700.),
                    )),
                    ..Default::default()
                },
                |ui| tab::show(ui, ws, id),
            );
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        draw(&ws);
        for (step, expected) in [
            ("Publishing the checked commit", "Publishing"),
            ("Deploying", "Deploying"),
            ("Waiting for the deployment to verify", "Verifying"),
        ] {
            let work = ws.integrations[0].merge.as_mut().unwrap();
            work.step = step.into();
            if expected != "Publishing" {
                work.progress[0].landed = Some("abc".into());
                work.progress[0].deploy_started = true;
            }
            let labels = draw(&ws);
            assert!(labels.iter().any(|s| s == expected), "{labels:?}");
            assert!(labels.iter().any(|s| s == "Show checks"));
        }
        ws.integrations[0].merge.as_mut().unwrap().policy = None;
        let labels = draw(&ws);
        assert!(
            !labels
                .iter()
                .any(|s| s.starts_with("Deploy") || s.starts_with("Verif"))
        );
        ws.integrations.clear();
        assert!(draw(&ws).iter().any(|s| s == "Queue is empty"));
    }

    #[test]
    fn heading_names_the_current_target_not_an_earlier_one() {
        let on_main = item(Some("origin"), "main", Some("trunk"));
        let on_preview = item(Some("origin"), "preview", Some("preview"));
        // Newest last: the project landed on preview most recently.
        let jobs = [&on_main, &on_preview];
        assert_eq!(target_label(&jobs, "preview"), "origin/preview");
        // Changed back: found by local branch, remote branch or remote/branch.
        for target in ["trunk", "main", "origin/main"] {
            assert_eq!(target_label(&jobs, target), "origin/main");
        }
        // A target nothing was submitted for yet is shown as saved.
        assert_eq!(target_label(&jobs, "release"), "release");
        assert_eq!(target_label(&[], "main"), "main");
    }
}
