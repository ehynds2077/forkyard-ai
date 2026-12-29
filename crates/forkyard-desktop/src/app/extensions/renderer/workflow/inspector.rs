//! Draft configuration and the review before creating a live run.
use super::*;
impl Editor {
    pub(super) fn setup_panel(&mut self, ui: &mut Ui, p: &Project, input: &Input<'_>, dirty: bool) {
        label(ui, "Task");
        ui.add(
            egui::TextEdit::multiline(&mut self.task)
                .desired_rows(5)
                .hint_text("What should this team deliver?"),
        );
        let todos: Vec<_> = input
            .todos
            .iter()
            .filter(|t| t.owner == TodoOwner::Project(p.id) && t.kind == TodoKind::Todo && !t.done)
            .collect();
        if !todos.is_empty() {
            ui.menu_button("Use a project to-do…", |ui| {
                for t in todos {
                    if ui.button(short(&t.title, 36)).clicked() {
                        self.task = format!("{}\n{}", t.title, t.details);
                        ui.close();
                    }
                }
            });
        }
        label(ui, "Supervised run");
        note(
            ui,
            format!("{} · {} steps", p.name, self.doc.graph.nodes.len()),
        );
        note(
            ui,
            "You launch each step. Scoped workers share the selected tree. A checkpoint commits changes. Joins only collect handoffs.",
        );
        for n in &self.doc.graph.nodes {
            if matches!(
                n.kind,
                Kind::Agent
                    | Kind::Command
                    | Kind::Merge
                    | Kind::Approval
                    | Kind::Checkpoint
                    | Kind::Compare
                    | Kind::Worktree
            ) {
                ui.colored_label(
                    color(n.kind),
                    format!(
                        "{}  ·  {}",
                        if n.kind == Kind::Agent {
                            n.options.mode.label()
                        } else {
                            n.kind.label()
                        },
                        n.title
                    ),
                );
            }
        }
        if let Err(e) = self.doc.graph.validate(Some((p, input.presets))) {
            ui.colored_label(theme::red(), e.to_string());
        } else if dirty {
            if ui.button("Save workflow").clicked() {
                self.update(Op::Save(self.doc.graph.clone()));
            }
        } else if ui
            .add_enabled(!self.task.trim().is_empty(), theme::primary("Start run"))
            .clicked()
        {
            self.update(Op::Start(self.task.clone()));
        }
    }

    pub(super) fn settings_panel(
        &mut self,
        ui: &mut Ui,
        saved: Option<&Workflow>,
        input: &Input<'_>,
    ) {
        label(ui, "Workflow name");
        ui.text_edit_singleline(&mut self.doc.graph.name);
        note(
            ui,
            format!(
                "{} steps · {} connections",
                self.doc.graph.nodes.len(),
                self.doc.graph.edges.len()
            ),
        );
        if let Err(e) = self.doc.graph.validate(None) {
            ui.colored_label(theme::wait(), e.to_string());
        } else {
            ui.colored_label(theme::live(), "Ready to rehearse");
        }
        if !input.sample
            && let Some(project) = self.project
            && ui.button("Save as a copy").clicked()
        {
            self.event = Some(Event::Update(Change {
                id: Uuid::new_v4(),
                expected: 0,
                project,
                op: Op::Save(self.doc.graph.clone()),
            }));
        }
        ui.separator();
        label(ui, "Share template");
        note(
            ui,
            "Includes prompts, layout and saved references. Review the text before sharing. No tasks or run history.",
        );
        if ui.button("Copy template JSON").clicked()
            && let Ok(s) = serde_json::to_string_pretty(&self.doc.graph)
        {
            ui.ctx().copy_text(s);
        }
        ui.add(
            egui::TextEdit::multiline(&mut self.import)
                .desired_rows(3)
                .hint_text("Paste template JSON"),
        );
        if ui
            .add_enabled(
                !self.import.trim().is_empty(),
                egui::Button::new("Open as draft"),
            )
            .clicked()
        {
            match serde_json::from_str::<Graph>(&self.import)
                .map_err(|e| e.to_string())
                .and_then(|g| g.check().map(|_| g).map_err(|e| e.to_string()))
            {
                Ok(g) => {
                    if self.doc.can_undo() || saved.is_some_and(|w| w.graph != self.doc.graph) {
                        self.pending = Some(Switch::Import(g));
                    } else {
                        self.switch(input, Switch::Import(g));
                    }
                }
                Err(e) => self.error = Some(e),
            }
        }
        if saved.is_some() && !input.sample {
            ui.separator();
            if !self.delete {
                if ui.button("Delete workflow…").clicked() {
                    self.delete = true;
                }
            } else {
                note(
                    ui,
                    "Remove the workflow and run history? Sessions are kept.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        self.update(Op::Delete);
                    }
                    if ui.button("Keep").clicked() {
                        self.delete = false;
                    }
                });
            }
        }
    }

    pub(super) fn inspector_header(&mut self, ui: &mut Ui) {
        let editing = !self.settings && !self.setup;
        let kind = self
            .doc
            .single()
            .and_then(|id| self.doc.graph.node(id))
            .map(|n| n.kind);
        let title = if self.setup {
            "Start a live run"
        } else if self.settings {
            "Workflow settings"
        } else {
            kind.map_or("Selection", Kind::label)
        };
        ui.horizontal(|ui| {
            if editing && let Some(k) = kind {
                let (rect, _) = ui.allocate_exact_size(vec2(28., 28.), Sense::hover());
                ui.painter()
                    .rect_filled(rect, 8., color(k).gamma_multiply(0.13));
                glyph(ui.painter(), rect.center(), 0.89, k, color(k));
            }
            ui.label(RichText::new(title).font(theme::font(17., Weight::Semibold)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("Close")
                    .on_hover_text("Close panel  ·  Esc")
                    .clicked()
                {
                    self.setup = false;
                    self.settings = false;
                    self.doc.selected.clear();
                    self.canvas.wire = None;
                }
                if editing && !self.doc.selected.is_empty() {
                    ui.menu_button("More", |ui| {
                        if ui.button("Duplicate").clicked() {
                            self.doc.duplicate();
                            self.canvas.fit();
                            ui.close();
                        }
                        if ui
                            .button(RichText::new("Delete").color(theme::red()))
                            .clicked()
                        {
                            self.doc.remove();
                            self.canvas.wire = None;
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text("Step actions");
                }
            });
        });
        ui.separator();
    }
    pub(super) fn inspect(&mut self, ui: &mut Ui, p: Option<&Project>, presets: &[AgentPreset]) {
        let Some(id) = self.doc.single() else {
            if !self.doc.selected.is_empty() {
                note(ui, format!("{} steps selected", self.doc.selected.len()));
            }
            return;
        };
        let g = &mut self.doc.graph;
        let Some(index) = g.nodes.iter().position(|n| n.id == id) else {
            return;
        };
        let kind = g.nodes[index].kind;
        let parents = g.ancestors(id);
        let upstream: Vec<_> = g
            .nodes
            .iter()
            .filter(|n| parents.contains(&n.id))
            .cloned()
            .collect();
        let peers: Vec<_> = g
            .nodes
            .iter()
            .filter(|a| {
                kind == Kind::Agent
                    && a.id != id
                    && a.reads_tree()
                    && !parents.contains(&a.id)
                    && !g.ancestors(a.id).contains(&id)
            })
            .cloned()
            .collect();
        let n = &mut g.nodes[index];
        label(ui, "Name");
        ui.add(egui::TextEdit::singleline(&mut n.title).hint_text("Step name"));
        if n.title.trim().is_empty() {
            ui.colored_label(theme::wait(), "Give this step a name.");
        }
        match kind {
            Kind::Start => {
                label(ui, "Trigger");
                theme::combo_box("trigger")
                    .width(ui.available_width())
                    .selected_text(n.options.trigger.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut n.options.trigger,
                            Trigger::ManualTask,
                            Trigger::ManualTask.label(),
                        );
                    });
                note(
                    ui,
                    "Start with Run live… and type a task or choose a project to-do.",
                );
                label(ui, "Next steps");
                routes::destinations(ui, g, id, false);
                ui.add_space(6.);
                label(ui, "Sample task");
                ui.add(
                    egui::TextEdit::multiline(&mut self.rehearsal_task)
                        .desired_rows(2)
                        .hint_text("Try a task in rehearsal"),
                );
                note(
                    ui,
                    "Rehearsal only. Live runs use the task you enter at launch.",
                );
                return;
            }
            Kind::Branch => {
                routes::condition(ui, g, id, &mut self.rehearsal_task);
                return;
            }
            Kind::Agent => {
                agent_mode(ui, n);
                label(ui, "Provider or preset");
                theme::combo_box(("provider", id))
                    .width(ui.available_width())
                    .selected_text(n.preset.as_deref().unwrap_or(n.provider.label()))
                    .show_ui(ui, |ui| {
                        for provider in [
                            Provider::Codex,
                            Provider::Claude,
                            Provider::OpenCode,
                            Provider::Pi,
                            Provider::Antigravity,
                        ] {
                            if n.one_shot()
                                && !matches!(provider, Provider::Claude | Provider::Codex)
                            {
                                continue;
                            }
                            if ui
                                .selectable_label(
                                    n.provider == provider && n.preset.is_none(),
                                    provider.label(),
                                )
                                .clicked()
                            {
                                n.provider = provider;
                                n.preset = None;
                            }
                        }
                        if !presets.is_empty() {
                            ui.separator();
                        }
                        for preset in presets {
                            if n.one_shot()
                                && !matches!(preset.provider, Provider::Claude | Provider::Codex)
                            {
                                continue;
                            }
                            if ui
                                .selectable_label(
                                    n.preset.as_ref() == Some(&preset.name),
                                    format!("{} · {}", preset.name, preset.provider.label()),
                                )
                                .clicked()
                            {
                                n.provider = preset.provider;
                                n.preset = Some(preset.name.clone());
                            }
                        }
                    });

                label(ui, "Instructions");
                ui.add(
                    egui::TextEdit::multiline(&mut n.text)
                        .desired_rows(3)
                        .hint_text("What should this agent do?"),
                );
                if n.options.strict && n.one_shot() {
                    ui.colored_label(theme::wait(), "Direct API · billed separately");
                }
                ui.add_space(5.);
                agent_settings(ui, n, &upstream, &peers);
            }
            Kind::Worktree => {
                workspace_picker(
                    ui,
                    "Fork from",
                    &mut n.source,
                    &upstream,
                    false,
                    Some("Project base"),
                );
                if n.source.is_none() {
                    label(ui, "Base branch");
                    ui.add(
                        egui::TextEdit::singleline(&mut n.options.base)
                            .hint_text("Project default"),
                    );
                    note(
                        ui,
                        "Create a branch in the primary repository. No agent starts.",
                    );
                } else {
                    note(
                        ui,
                        "Fork the committed tip. Add a checkpoint first to include uncommitted edits.",
                    );
                }
                section(
                    ui,
                    "After landing",
                    if n.options.cleanup { "Archive" } else { "Keep" },
                    false,
                    |ui| {
                        ui.checkbox(&mut n.options.cleanup, "Archive after landing");
                        note(
                            ui,
                            "Requires a clean, idle checkout and a final merge step.",
                        );
                    },
                );
            }
            Kind::Checkpoint => {
                workspace_picker(ui, "Worktree", &mut n.source, &upstream, true, None);
                note(
                    ui,
                    "On confirmation, stage all changes and commit with the step name. Use this snapshot to start a fork.",
                );
            }
            Kind::Compare => {
                workspace_picker(ui, "Candidate A", &mut n.source, &upstream, false, None);
                workspace_picker(
                    ui,
                    "Candidate B",
                    &mut n.options.other,
                    &upstream,
                    false,
                    None,
                );
                note(
                    ui,
                    "Review diff stats and handoffs. Your selection becomes the workspace for later checks and merges.",
                );
            }
            Kind::Command | Kind::Merge => {
                if n.kind == Kind::Command {
                    label(ui, "Saved project command");
                    let commands = p.map_or(&[][..], |p| p.commands.as_slice());
                    let selected = commands.iter().find(|c| Some(c.id) == n.command);
                    theme::combo_box(("check", id))
                        .width(ui.available_width())
                        .selected_text(selected.map_or("Choose command", |c| c.name.as_str()))
                        .show_ui(ui, |ui| {
                            for c in commands {
                                ui.selectable_value(&mut n.command, Some(c.id), &c.name);
                            }
                        });
                    if let Some(cmd) = selected {
                        ui.monospace(&cmd.command);
                    }
                    if commands.is_empty() {
                        note(ui, "Save a command in the project before a live run.");
                    }
                }

                workspace_picker(
                    ui,
                    if kind == Kind::Merge {
                        "Branch to merge"
                    } else {
                        "Working folder"
                    },
                    &mut n.source,
                    &upstream,
                    false,
                    (kind == Kind::Command).then_some("Project checkout"),
                );
                note(
                    ui,
                    if kind == Kind::Merge {
                        "You confirm before submitting the branch’s commits to the merge queue."
                    } else {
                        "Runs without input. Conditions can check the exit status."
                    },
                );
            }
            Kind::Approval | Kind::Notify => {
                let review = kind == Kind::Approval;
                label(
                    ui,
                    if review {
                        "Review question"
                    } else {
                        "Run note"
                    },
                );
                ui.add(
                    egui::TextEdit::multiline(&mut n.text)
                        .desired_rows(4)
                        .hint_text(if review {
                            "What needs approval?"
                        } else {
                            "Message to include in the run"
                        }),
                );
                note(
                    ui,
                    if review {
                        "Waits for your decision. Connect a condition to route a rejection."
                    } else {
                        "Appears in the run history."
                    },
                );
            }
            Kind::Join => {
                note(ui, "Waits for all active inputs. Branches stay separate.");
            }
        }
        if let Err(e) = g.check_options(&g.nodes[index]) {
            ui.colored_label(theme::wait(), e.to_string());
        }
        let incoming: Vec<_> = g.parents(id).map(|e| (e.from, e.no)).collect();
        let outgoing = g.edges.iter().filter(|e| e.from == id).count();
        let summary = format!("{} in · {outgoing} out", incoming.len());
        section(ui, "Connections", &summary, kind == Kind::Join, |ui| {
            if incoming.is_empty() {
                note(ui, "Drag a wire from an earlier step to connect it.");
            } else {
                label(ui, "From");
                for (from, no) in incoming {
                    let source = g.node(from).unwrap();
                    let title = short(&source.display_title(), 24);
                    let c = if source.kind == Kind::Branch {
                        if no { theme::red() } else { theme::live() }
                    } else {
                        color(source.kind)
                    };
                    ui.horizontal(|ui| {
                        theme::dot(ui, c);
                        ui.label(title);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text("Disconnect").clicked() {
                                g.edges
                                    .retain(|e| !(e.to == id && e.from == from && e.no == no));
                            }
                        });
                    });
                }
            }
            if kind == Kind::Join && g.parents(id).count() < 2 {
                ui.colored_label(theme::wait(), "Connect at least two inputs.");
            }
            label(ui, "Next steps");
            routes::destinations(ui, g, id, false);
        });
    }
}

/// Keep summaries visible when secondary settings are folded. Open state
/// is local to this document and node, never part of a saved workflow.
fn section(ui: &mut Ui, title: &str, summary: &str, initial: bool, content: impl FnOnce(&mut Ui)) {
    let key = ui.scope_id().with(("inspector-section", title));
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(key)).unwrap_or(initial);
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::click());
    if response.clicked() {
        open = !open;
    }
    ui.data_mut(|d| d.insert_temp(key, open));
    let hot = response.hovered() || response.has_focus();
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let ink = if open || hot {
        theme::accent()
    } else {
        theme::subtle()
    };
    let p = ui.painter();
    p.rect_filled(r, 7., if hot { theme::edge() } else { theme::canvas() });
    let center = r.left_center() + vec2(15., 0.);
    let pts = if open {
        [vec2(-4., -2.), vec2(0., 2.), vec2(4., -2.)]
    } else {
        [vec2(-2., -4.), vec2(2., 0.), vec2(-2., 4.)]
    };
    p.add(egui::Shape::line(
        pts.into_iter().map(|v| center + v).collect(),
        Stroke::new(1.5, ink),
    ));
    let title_rect = p.text(
        center + vec2(13., 0.),
        Align2::LEFT_CENTER,
        title,
        theme::font(13., Weight::Semibold),
        theme::title(),
    );
    let detail = theme::one_line(
        ui,
        summary,
        theme::font(12., Weight::Medium),
        theme::subtle(),
        (r.right() - title_rect.right() - 21.).max(0.),
    );
    p.galley(
        r.right_center() - vec2(detail.size().x + 10., detail.size().y * 0.5),
        detail,
        theme::subtle(),
    );
    if open {
        ui.push_id(title, content);
        ui.add_space(4.);
    }
}
fn workspace_picker(
    ui: &mut Ui,
    title: &str,
    selection: &mut Option<u32>,
    upstream: &[Node],
    direct: bool,
    default: Option<&str>,
) {
    label(ui, title);
    let choices: Vec<_> = upstream
        .iter()
        .filter(|n| {
            if direct {
                n.kind == Kind::Worktree
            } else {
                n.resource()
            }
        })
        .collect();
    theme::combo_box(("resource", title))
        .width(ui.available_width())
        .selected_text(
            choices
                .iter()
                .find(|n| Some(n.id) == *selection)
                .map_or(default.unwrap_or("Choose worktree"), |n| n.title.as_str()),
        )
        .show_ui(ui, |ui| {
            if let Some(option) = default {
                ui.selectable_value(selection, None, option);
            }
            for n in &choices {
                ui.selectable_value(
                    selection,
                    Some(n.id),
                    format!("{} · {}", n.title, n.kind.label()),
                );
            }
        });
    if choices.is_empty() && default.is_none() {
        note(ui, "Connect a worktree upstream first.");
    }
}
fn agent_mode(ui: &mut Ui, n: &mut Node) {
    label(ui, "Agent mode");
    let old = n.options.mode;
    theme::combo_box(("mode", n.id))
        .width(ui.available_width())
        .selected_text(old.label())
        .show_ui(ui, |ui| {
            for mode in [Mode::Lightweight, Mode::Reader, Mode::Scoped, Mode::Session] {
                ui.selectable_value(&mut n.options.mode, mode, mode.label())
                    .on_hover_text(mode_description(mode));
            }
        });
    if old != n.options.mode {
        if !n.reads_tree() {
            n.source = None;
            n.options.read.clear();
        }
        if n.options.mode != Mode::Scoped {
            n.options.write.clear();
        }
        if !n.one_shot() {
            n.options.fields.clear();
            n.options.strict = false;
        }
        if n.one_shot() && !matches!(n.provider, Provider::Codex | Provider::Claude) {
            n.provider = Provider::Codex;
            n.preset = None;
        }
    }
    note(ui, mode_description(n.options.mode));
}
fn mode_description(mode: Mode) -> &'static str {
    match mode {
        Mode::Session => "Interactive session with its own branch.",
        Mode::Lightweight => "One response, no files or sidebar session.",
        Mode::Reader => "One response from selected files. Cannot publish changes.",
        Mode::Scoped => "Edits only the paths you allow in a shared worktree.",
    }
}
fn agent_settings(ui: &mut Ui, n: &mut Node, upstream: &[Node], peers: &[Node]) {
    if n.reads_tree() {
        let workspace = upstream
            .iter()
            .find(|a| a.kind == Kind::Worktree && Some(a.id) == n.source);
        let missing = workspace.is_none()
            || if n.options.mode == Mode::Scoped {
                n.options.write.trim().is_empty()
            } else {
                n.options.read.trim().is_empty()
            };
        let summary = if missing {
            "Set paths"
        } else if peers.iter().any(|p| p.source == n.source && p.overlaps(n)) {
            "Paths overlap"
        } else {
            workspace.map_or("Choose tree", |w| &w.title)
        };
        section(ui, "File access", summary, missing, |ui| {
            workspace_picker(ui, "Shared worktree", &mut n.source, upstream, true, None);
            if n.options.mode == Mode::Scoped {
                label(ui, "Read & write");
                ui.add(
                    egui::TextEdit::singleline(&mut n.options.write).hint_text("src/ui, tests/ui"),
                );
            }
            label(ui, "Read only");
            ui.add(egui::TextEdit::singleline(&mut n.options.read).hint_text("docs/api.md"));
            note(
                ui,
                "Relative files or folders, separated by commas. Up to 128 text files, 256 KiB total.",
            );
            for peer in peers
                .iter()
                .filter(|p| p.source == n.source && n.source.is_some())
            {
                if n.overlaps(peer) {
                    ui.colored_label(
                        theme::wait(),
                        format!("Overlaps with {}", peer.display_title()),
                    );
                } else {
                    ui.colored_label(
                        theme::live(),
                        format!("Can run alongside {}", peer.display_title()),
                    );
                }
            }
        });
    }
    let agents: Vec<_> = upstream.iter().filter(|s| s.kind == Kind::Agent).collect();
    if upstream.iter().any(|s| s.kind != Kind::Start)
        || !n.options.inputs.is_empty()
        || n.options.task_only
    {
        let summary = if n.options.task_only {
            "Task only".into()
        } else if n.options.inputs.is_empty() {
            "All results".into()
        } else {
            format!("{} selected", n.options.inputs.len())
        };
        section(ui, "Inputs", &summary, false, |ui| {
            note(ui, "The original task is always included.");
            let mut task = n.options.task_only;
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(task, "Task only").clicked() {
                    task = true;
                    n.options.inputs.clear();
                }
                if ui
                    .selectable_label(!task && n.options.inputs.is_empty(), "All results")
                    .clicked()
                {
                    task = false;
                    n.options.inputs.clear();
                }
            });
            n.options.task_only = task;
            if !agents.is_empty() {
                label(ui, "Or choose specific results");
                for a in agents {
                    let mut checked = n.options.inputs.contains_key(&a.id);
                    if ui
                        .checkbox(&mut checked, a.display_title().as_ref())
                        .changed()
                    {
                        if checked {
                            n.options.task_only = false;
                            n.options.inputs.insert(a.id, vec![]);
                        } else {
                            n.options.inputs.remove(&a.id);
                        }
                    }
                    if let Some(fields) = n.options.inputs.get_mut(&a.id) {
                        let names = a.available_fields();
                        if !names.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                if ui.selectable_label(fields.is_empty(), "All").clicked() {
                                    fields.clear();
                                }
                                for field in names {
                                    let on = fields.contains(&field);
                                    if ui.selectable_label(on, &field).clicked() {
                                        if on {
                                            fields.retain(|v| *v != field);
                                        } else {
                                            fields.push(field);
                                        }
                                    }
                                }
                            });
                        }
                    }
                }
            }
            if n.options.inputs.iter().any(|(id, fields)| {
                !upstream.iter().any(|a| {
                    a.id == *id && fields.iter().all(|key| a.available_fields().contains(key))
                })
            }) && ui.button("Reset missing inputs").clicked()
            {
                n.options.inputs.clear();
            }
        });
    }
    if !n.one_shot() {
        return;
    }
    let fields = n
        .options
        .fields
        .lines()
        .filter(|s| !s.trim().is_empty())
        .count();
    let summary = match fields {
        0 => "Plain text".into(),
        1 => "1 field".into(),
        _ => format!("{fields} fields"),
    };
    section(ui, "Output", &summary, false, |ui| output_fields(ui, n));
    let summary = format!(
        "{} · {}s",
        if n.options.strict {
            "Direct API"
        } else {
            "Local CLI"
        },
        n.options.limit()
    );
    section(ui, "Advanced", &summary, false, |ui| {
        if n.reads_tree() {
            label(ui, "Overlapping paths");
            theme::combo_box(("conflict", n.id))
                .width(ui.available_width())
                .selected_text(format!("{:?}", n.options.conflict))
                .show_ui(ui, |ui| {
                    for (v, name) in [
                        (Conflict::Wait, "Wait in queue"),
                        (Conflict::Ask, "Ask before waiting"),
                        (Conflict::Deny, "Block launch"),
                    ] {
                        ui.selectable_value(&mut n.options.conflict, v, name);
                    }
                });
        }

        label(ui, "Provider access");
        ui.checkbox(&mut n.options.strict, "Direct API · no tools");
        note(
            ui,
            if n.options.strict {
                "Separate API billing. Requires an API key and a preset with a model."
            } else {
                "Uses your local CLI in a temporary directory with restricted tools."
            },
        );
        ui.horizontal(|ui| {
            ui.label("Time limit");
            let mut secs = n.options.limit();
            if ui
                .add(egui::DragValue::new(&mut secs).range(5..=3600).suffix(" s"))
                .changed()
            {
                n.options.timeout = secs;
            }
        });
    });
}

fn output_fields(ui: &mut Ui, n: &mut Node) {
    let mut rows = Vec::new();
    let mut malformed = false;
    for line in n
        .options
        .fields
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if let Some((name, kind)) = line.split_once(':')
            && matches!(kind.trim(), "string" | "number" | "boolean" | "list")
        {
            rows.push((name.trim().to_owned(), kind.trim().to_owned()));
        } else {
            malformed = true;
        }
    }
    if malformed {
        label(ui, "Repair output fields");
        ui.add(egui::TextEdit::multiline(&mut n.options.fields).desired_rows(2));
        note(ui, "Use name:type on each line, for example ready:boolean.");
        return;
    }
    if rows.is_empty() {
        note(
            ui,
            "Returns plain text. Add fields for conditions and downstream steps.",
        );
    } else {
        note(ui, "Each field is required. Lists contain text items.");
    }
    let mut remove = None;
    let mut changed = false;
    for (i, (name, kind)) in rows.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal(|ui| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(name)
                            .desired_width((ui.available_width() - 144.).max(54.))
                            .hint_text("Field name")
                            .char_limit(48),
                    )
                    .changed();
                let types = [
                    ("string", "Text"),
                    ("number", "Number"),
                    ("boolean", "Yes / no"),
                    ("list", "List"),
                ];
                theme::combo_box("field-type")
                    .width(90.)
                    .selected_text(
                        types
                            .iter()
                            .find(|(key, _)| key == kind)
                            .map_or("Text", |(_, title)| *title),
                    )
                    .show_ui(ui, |ui| {
                        for (key, title) in types {
                            changed |= ui.selectable_value(kind, key.into(), title).changed();
                        }
                    });
                if ui.small_button("×").on_hover_text("Remove field").clicked() {
                    remove = Some(i);
                }
            })
        });
    }
    if let Some(i) = remove {
        rows.remove(i);
        changed = true;
    }
    if rows.len() < 16 && ui.button("+ Add field").clicked() {
        let mut i = rows.len() + 1;
        while rows.iter().any(|(k, _)| k == &format!("field_{i}")) {
            i += 1;
        }
        rows.push((format!("field_{i}"), "string".into()));
        changed = true;
    }
    if changed {
        n.options.fields = rows
            .into_iter()
            .map(|(name, kind)| format!("{name}:{kind}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
}
