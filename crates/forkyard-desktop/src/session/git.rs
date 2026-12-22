//! Live checkout information for visible session panes only.
use std::{
    borrow::Cow,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use eframe::egui::{self, RichText};
use forkyard_core::{Session, SessionId, SessionStatus, Workspace};
use forkyard_git::Checkout;

use crate::shared::theme;

const REFRESH_INTERVAL: Duration = Duration::from_secs(3);
type CheckoutResult = Result<Option<Checkout>, String>;

struct Snapshot {
    value: Option<CheckoutResult>,
    pending: Option<mpsc::Receiver<CheckoutResult>>,
    checked: Option<Instant>,
    seen: Instant,
}

#[derive(Default)]
pub struct SessionGit {
    pub rpc: Option<forkyard_protocol::client::Rpc>,
    snapshots: HashMap<PathBuf, Snapshot>,
}

impl SessionGit {
    pub fn panel(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace,
        session: SessionId,
        pane: uuid::Uuid,
    ) {
        // A narrow split keeps its footer close to the edge, as its tabs are.
        let inset = if ui.available_width() >= 560.0 {
            30
        } else {
            10
        };
        let bar = egui::Panel::bottom(("session_git", pane))
            .exact_size(42.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::canvas())
                    .inner_margin(egui::Margin::symmetric(inset, 4)),
            )
            .show(ui, |ui| self.show(ui, workspace, session))
            .response
            .rect;
        ui.painter().hline(
            bar.x_range(),
            bar.top() + 0.5,
            egui::Stroke::new(1.0, theme::edge()),
        );
    }

    fn show(&mut self, ui: &mut egui::Ui, workspace: &Workspace, session: SessionId) {
        let (Ok(session), Ok(folders)) = (
            workspace.session(session),
            workspace.working_folders(session),
        ) else {
            ui.label(
                RichText::new("Session folder unavailable")
                    .small()
                    .color(theme::subtle()),
            );
            return;
        };
        if session.status == SessionStatus::Provisioning {
            ui.label(
                RichText::new("Preparing session workspace…")
                    .small()
                    .color(theme::subtle()),
            );
            return;
        }
        let Some(primary) = folders.first() else {
            return;
        };
        self.refresh(&folders, ui.ctx());
        let summary = summary_for(primary, &self.snapshots);
        footer(ui, &summary, session, folders.len(), |ui| {
            ui.set_max_width(420.0);
            ui.strong("Session workspace");
            for (index, folder) in folders.iter().enumerate() {
                ui.separator();
                let summary = summary_for(folder, &self.snapshots);
                if folders.len() > 1 {
                    ui.label(
                        RichText::new(if index == 0 {
                            "Primary folder"
                        } else {
                            "Additional folder"
                        })
                        .small()
                        .color(theme::subtle()),
                    );
                }
                ui.label(RichText::new(&summary.branch).monospace());
                ui.label(format!("{} · {}", summary.kind.label(), summary.name));
                ui.add(
                    egui::Label::new(
                        RichText::new(folder.display().to_string())
                            .small()
                            .color(theme::subtle()),
                    )
                    .wrap(),
                );
                if let Some(Err(error)) = &self.snapshots[folder].value {
                    ui.add(
                        egui::Label::new(RichText::new(error).small().color(theme::wait())).wrap(),
                    );
                }
                ui.horizontal(|ui| {
                    if ui.small_button("Copy folder path").clicked() {
                        ui.ctx().copy_text(folder.display().to_string());
                        ui.close();
                    }
                    if let Some(Ok(Some(checkout))) = &self.snapshots[folder].value
                        && !checkout.detached
                        && ui.small_button("Copy branch").clicked()
                    {
                        ui.ctx().copy_text(checkout.branch.clone());
                        ui.close();
                    }
                });
            }
            ui.separator();
            if ui.button("Refresh Git status").clicked() {
                for folder in &folders {
                    self.snapshots.get_mut(folder).unwrap().checked = None;
                }
                ui.ctx().request_repaint();
                ui.close();
            }
        });
    }

    fn refresh(&mut self, folders: &[PathBuf], ctx: &egui::Context) {
        // Split panes share a snapshot; hidden sessions do not keep polling.
        self.snapshots.retain(|_, snapshot| {
            snapshot.pending.is_some() || snapshot.seen.elapsed() < Duration::from_secs(60)
        });
        for folder in folders {
            let snapshot = self
                .snapshots
                .entry(folder.clone())
                .or_insert_with(|| Snapshot {
                    value: None,
                    pending: None,
                    checked: None,
                    seen: Instant::now(),
                });
            snapshot.seen = Instant::now();
            if let Some(receiver) = &snapshot.pending {
                let result = match receiver.try_recv() {
                    Ok(result) => Some(result),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Err("Git check stopped unexpectedly".into()))
                    }
                    Err(mpsc::TryRecvError::Empty) => None,
                };
                if let Some(result) = result {
                    snapshot.value = Some(result);
                    snapshot.pending = None;
                    snapshot.checked = Some(Instant::now());
                }
            }
            if snapshot.pending.is_none()
                && snapshot
                    .checked
                    .is_none_or(|checked| checked.elapsed() >= REFRESH_INTERVAL)
            {
                let (sender, receiver) = mpsc::channel();
                snapshot.pending = Some(receiver);
                let folder = folder.clone();
                let rpc = self.rpc.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = query_checkout(rpc, folder).map_err(|error| format!("{error:#}"));
                    let _ = sender.send(result);
                    ctx.request_repaint();
                });
            }
            ctx.request_repaint_after(snapshot.checked.map_or(REFRESH_INTERVAL, |checked| {
                if snapshot.pending.is_some() {
                    REFRESH_INTERVAL
                } else {
                    REFRESH_INTERVAL.saturating_sub(checked.elapsed())
                }
            }));
        }
    }
}

struct Summary {
    branch: String,
    name: String,
    kind: CheckoutKind,
    detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckoutKind {
    Worktree,
    Main,
    Folder,
}

impl CheckoutKind {
    fn label(self) -> &'static str {
        match self {
            Self::Worktree => "Worktree",
            Self::Main => "Main checkout",
            Self::Folder => "Folder",
        }
    }
}

impl Summary {
    fn footer_names<'a>(&'a self, session: SessionId, title: &'a str) -> (&'a str, Cow<'a, str>) {
        let mut name = self.name.as_str();
        let mut branch = Cow::Borrowed(self.branch.as_str());
        if self.kind == CheckoutKind::Worktree {
            let id = session.to_string();
            if name == id && !title.trim().is_empty() {
                name = title.trim();
            }
            if forkyard_git::session_branch_name(&self.branch) == Some(id.as_str()) {
                let prefix = &self.branch[..self.branch.len() - id.len()];
                branch = Cow::Owned(format!("{prefix}{}…", &id[..8]));
            }
        }
        (name, branch)
    }
}

fn summary_for(folder: &Path, snapshots: &HashMap<PathBuf, Snapshot>) -> Summary {
    summary(
        folder,
        snapshots
            .get(folder)
            .and_then(|snapshot| snapshot.value.as_ref()),
    )
}

fn summary(folder: &Path, value: Option<&CheckoutResult>) -> Summary {
    let (branch, kind, root) = match value {
        Some(Ok(Some(checkout))) => (
            if checkout.detached {
                format!("Detached · {}", checkout.branch)
            } else {
                checkout.branch.clone()
            },
            if checkout.linked_worktree {
                CheckoutKind::Worktree
            } else {
                CheckoutKind::Main
            },
            checkout.root.as_path(),
        ),
        Some(Ok(None)) => ("No Git".into(), CheckoutKind::Folder, folder),
        Some(Err(_)) => ("Git unavailable".into(), CheckoutKind::Folder, folder),
        None => ("Checking Git…".into(), CheckoutKind::Folder, folder),
    };
    let name = root
        .file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy();
    let detail = format!(
        "{} · {name}\n{branch}\nCheckout: {}\nSession folder: {}",
        kind.label(),
        root.display(),
        folder.display()
    );
    Summary {
        branch,
        name: name.into_owned(),
        kind,
        detail,
    }
}

fn footer(
    ui: &mut egui::Ui,
    summary: &Summary,
    session: &Session,
    folders: usize,
    menu: impl FnOnce(&mut egui::Ui),
) {
    ui.spacing_mut().item_spacing.x = 6.0;
    ui.spacing_mut().button_padding = egui::vec2(6.0, 2.0);
    ui.spacing_mut().interact_size.y = 22.0;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let label = if folders > 1 {
            format!("{folders} folders")
        } else {
            "Details".into()
        };
        let chevron = egui::Atom::paint(egui::vec2(10.0, 10.0), |ui, args| {
            let c = args.rect.center();
            ui.painter().add(egui::Shape::line(
                vec![
                    c + egui::vec2(-3.5, 1.5),
                    c - egui::vec2(0.0, 2.0),
                    c + egui::vec2(3.5, 1.5),
                ],
                egui::Stroke::new(1.3, args.fallback_text_color),
            ));
        });
        let button = egui::Button::new((
            RichText::new(label).size(13.0).color(theme::subtle()),
            chevron,
        ))
        .gap(5.0)
        .frame_when_inactive(false);
        theme::menu_button(button)
            .ui(ui, menu)
            .0
            .on_hover_text("Show session workspace details");

        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            checkout_labels(ui, summary, session);
        });
    });
}

fn checkout_labels(ui: &mut egui::Ui, summary: &Summary, session: &Session) {
    if ui.available_width() < 32.0 {
        return;
    }
    checkout_badge(ui, summary.kind).on_hover_text(&summary.detail);
    let (name, branch) = summary.footer_names(session.id, &session.title);
    let name = RichText::new(name)
        .font(theme::font(13.0, theme::Weight::Medium))
        .color(theme::body());
    let branch = RichText::new(branch.as_ref())
        .font(theme::mono(12.0))
        .color(theme::subtle());
    let width_of = |text: &RichText| {
        egui::WidgetText::from(text.clone())
            .into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body)
            .size()
            .x
    };
    let available = ui.available_width();
    let icon_size = egui::Vec2::splat(16.0);
    let group_gap = 4.0;
    let text_space =
        (available - icon_size.x - group_gap - 2.0 * ui.spacing().item_spacing.x).max(0.0);
    let branch_width = width_of(&branch);
    let branch_space = text_space - width_of(&name).min(text_space * 0.56);
    // A short ref can fit even in a split pane. Leave a longer one in Details
    // when the only part we could show inline would be a prefix like "forkyard/".
    let show_branch = branch_space >= branch_width.min(64.0);
    let name_space = if show_branch {
        text_space - branch_space.min(branch_width)
    } else {
        available
    };
    let label = |ui: &mut egui::Ui, text| {
        ui.add(
            egui::Label::new(text)
                .truncate()
                .show_tooltip_when_elided(false),
        )
        .on_hover_text(&summary.detail);
    };
    ui.allocate_ui(egui::vec2(name_space, 20.0), |ui| label(ui, name));
    if show_branch {
        ui.add_space(group_gap);
        let (icon, _) = ui.allocate_exact_size(icon_size, egui::Sense::hover());
        branch_icon(ui, icon.center());
        label(ui, branch);
    }
}

fn checkout_badge(ui: &mut egui::Ui, kind: CheckoutKind) -> egui::Response {
    let show_label = ui.available_width() >= 280.0;
    let (ink, fill) = if kind == CheckoutKind::Worktree {
        (theme::accent(), theme::select())
    } else {
        (theme::subtle(), theme::surface())
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::hover());
            let c = rect.center();
            let point = |x, y| c + egui::vec2(x, y);
            ui.painter().add(egui::Shape::closed_line(
                vec![
                    point(-5.5, -4.0),
                    point(-1.5, -4.0),
                    point(0.5, -2.0),
                    point(5.5, -2.0),
                    point(5.5, 4.0),
                    point(-5.5, 4.0),
                ],
                egui::Stroke::new(1.2, ink),
            ));
            if show_label {
                ui.add(
                    egui::Label::new(RichText::new(kind.label()).size(11.5).color(ink)).extend(),
                );
            }
        })
        .response
}

fn branch_icon(ui: &egui::Ui, center: egui::Pos2) {
    crate::shared::art::Icon::BRANCH.paint(ui, center, 13.6, theme::subtle());
}

fn query_checkout(
    rpc: Option<forkyard_protocol::client::Rpc>,
    path: PathBuf,
) -> anyhow::Result<Option<Checkout>> {
    #[cfg(test)]
    if rpc.is_none() {
        return forkyard_git::checkout(&path);
    }
    rpc.ok_or_else(|| anyhow::anyhow!("Backend disconnected"))?
        .call(forkyard_protocol::backend::Command::Checkout { path })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footer_reserves_space_and_truncates_long_names_in_split_panes() {
        let worktree = "a-long-worktree-name-that-must-fit-the-footer";
        let branch = "forkyard/a-very-long-branch-name-for-an-isolated-session";
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().to_path_buf();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", folder.clone(), "main")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Session",
                "",
                forkyard_core::Provider::Codex,
                forkyard_core::SessionRole::Worker,
            )
            .unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut status = SessionGit::default();
        status.snapshots.insert(
            folder.clone(),
            Snapshot {
                value: Some(Ok(Some(Checkout {
                    root: folder.join(worktree),
                    branch: branch.into(),
                    detached: false,
                    linked_worktree: true,
                }))),
                pending: None,
                checked: Some(Instant::now()),
                seen: Instant::now(),
            },
        );
        let pane = uuid::Uuid::new_v4();
        // Wide enough for both of these names in full, and three that are not.
        for width in [150.0, 220.0, 420.0, 1200.0] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 320.0));
            let mut body = egui::Rect::NOTHING;
            for _ in 0..3 {
                // On a busy machine this test can outlast REFRESH_INTERVAL. The
                // panel would then check the temporary folder for real and
                // replace the checkout the assertions below are about.
                status.snapshots.get_mut(&folder).unwrap().checked = Some(Instant::now());
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        status.panel(ui, &workspace, session, pane);
                        body = ui.available_rect_before_wrap();
                    },
                );
                output.textures_delta.clear();
                assert!(body.bottom() <= screen.bottom() - 32.0);
                let mut labels = HashMap::new();
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        if text.galley.text().is_empty() {
                            continue;
                        }
                        let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                        labels.insert(text.galley.text(), (rect, text.galley.elided));
                        assert!(
                            rect.top() >= body.bottom(),
                            "Footer must stay below the content: {rect:?}, {body:?}"
                        );
                        assert!(
                            rect.right() <= screen.right() + 1.0,
                            "Footer must fit at width {width}: {rect:?}"
                        );
                        assert!(
                            rect.bottom() <= screen.bottom(),
                            "Footer must stay in the pane"
                        );
                    }
                }
                let (name_rect, name_elided) = labels[worktree];
                let (details, _) = labels["Details"];
                assert!(name_rect.right() < details.left());
                assert!(details.right() >= screen.right() - 60.0);
                if width >= 420.0 {
                    let (branch_rect, branch_elided) = labels[branch];
                    let gap = branch_rect.left() - name_rect.right();
                    assert!(
                        (16.0..=36.0).contains(&gap),
                        "Branch belongs next to the name: {gap}"
                    );
                    assert!(branch_rect.right() < details.left());
                    assert_eq!(branch_elided, width < 1200.0);
                } else {
                    assert!(!labels.contains_key(branch));
                }
                assert_eq!(name_elided, width < 1200.0);
            }
        }
    }

    #[test]
    fn footer_uses_the_session_title_only_for_its_generated_worktree_name() {
        let id = SessionId::new_v4();
        let folder = PathBuf::from("/worktrees").join(id.to_string());
        let branch = format!("forkyard/{id}");
        let checkout = Checkout {
            root: folder.clone(),
            branch: branch.clone(),
            detached: false,
            linked_worktree: true,
        };
        let managed = summary(&folder, Some(&Ok(Some(checkout.clone()))));
        let (name, short_branch) = managed.footer_names(id, "Fix layout");
        assert_eq!(name, "Fix layout");
        assert_eq!(short_branch, format!("forkyard/{}…", &id.to_string()[..8]));
        assert!(managed.detail.contains(&branch));
        assert!(managed.detail.contains(folder.to_str().unwrap()));
        let other = managed.footer_names(SessionId::new_v4(), "Review");
        assert_eq!(other.0, id.to_string());
        assert_eq!(other.1, branch);

        let named = Checkout {
            root: PathBuf::from("/worktrees/layout"),
            branch: "feature/layout".into(),
            ..checkout
        };
        let custom = summary(&folder, Some(&Ok(Some(named))));
        let (name, branch) = custom.footer_names(id, "Fix layout");
        assert_eq!(name, "layout");
        assert_eq!(branch, "feature/layout");
    }

    #[test]
    fn asynchronous_checks_refresh_and_do_not_mix_session_folders() {
        let folder = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let paths = vec![folder.path().to_path_buf(), other.path().to_path_buf()];
        let ctx = egui::Context::default();
        let mut status = SessionGit::default();
        let wait = |status: &mut SessionGit| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                status.refresh(&paths, &ctx);
                if paths
                    .iter()
                    .all(|path| status.snapshots[path].pending.is_none())
                {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut status);
        assert!(matches!(status.snapshots[&paths[0]].value, Some(Ok(None))));
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(folder.path())
                .args(["init", "-b", "feature/new"])
                .output()
                .unwrap()
                .status
                .success()
        );
        status.snapshots.get_mut(&paths[0]).unwrap().checked =
            Some(Instant::now() - REFRESH_INTERVAL);
        wait(&mut status);
        assert_eq!(
            summary_for(&paths[0], &status.snapshots).branch,
            "feature/new"
        );
        assert_eq!(summary_for(&paths[1], &status.snapshots).branch, "No Git");
    }
}
