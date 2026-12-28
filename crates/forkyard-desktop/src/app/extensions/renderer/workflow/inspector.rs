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
    pub(super) fn inspect(&mut self, ui: &mut Ui, p: Option<&Project>, presets: &[AgentPreset]) {
        if let Some(id) = self.doc.single() {
            let g = &mut self.doc.graph;
            let parents = g.ancestors(id);
            let upstream: Vec<_> = g
                .nodes
                .iter()
                .filter(|a| parents.contains(&a.id))
                .cloned()
                .collect();
            let sources: Vec<_> = g
                .nodes
                .iter()
                .filter(|a| a.resource() && parents.contains(&a.id))
                .map(|a| (a.id, a.title.clone()))
                .collect();
            let peers: Vec<_> = g
                .nodes
                .iter()
                .filter(|a| {
                    a.id != id
                        && a.reads_tree()
                        && !parents.contains(&a.id)
                        && !g.ancestors(a.id).contains(&id)
                })
                .cloned()
                .collect();
            let Some(n) = g.nodes.iter_mut().find(|n| n.id == id) else {
                return;
            };
            theme::badge(ui, n.kind.label(), color(n.kind));
            label(ui, "Step name");
            ui.text_edit_singleline(&mut n.title);
            match n.kind {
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
                                    && !matches!(
                                        preset.provider,
                                        Provider::Claude | Provider::Codex
                                    )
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
                            .hint_text("Describe what this agent should do"),
                    );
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
                    ui.checkbox(&mut n.options.cleanup, "Archive after landing");
                    note(
                        ui,
                        "Keeps the branch by default. Automatic cleanup requires a clean, idle checkout and a final merge step.",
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
                    label(ui, "Working folder");
                    let default = if n.kind == Kind::Command {
                        "Project checkout"
                    } else {
                        "Choose workspace"
                    };
                    theme::combo_box(("source", id))
                        .width(ui.available_width())
                        .selected_text(
                            sources
                                .iter()
                                .find(|(sid, _)| Some(*sid) == n.source)
                                .map_or(default, |(_, name)| name.as_str()),
                        )
                        .show_ui(ui, |ui| {
                            if n.kind == Kind::Command {
                                ui.selectable_value(&mut n.source, None, default);
                            }
                            for (sid, title) in &sources {
                                ui.selectable_value(&mut n.source, Some(*sid), title);
                            }
                        });
                    note(
                        ui,
                        if n.kind == Kind::Merge {
                            "Submit the chosen branch’s commits to the project merge queue after confirmation."
                        } else {
                            "Checks run non-interactively. Only the exit status is recorded."
                        },
                    );
                }
                Kind::Approval | Kind::Notify => {
                    label(
                        ui,
                        if n.kind == Kind::Approval {
                            "Review question"
                        } else {
                            "Run note"
                        },
                    );
                    ui.add(egui::TextEdit::multiline(&mut n.text).desired_rows(4));
                }
                Kind::Join => note(
                    ui,
                    "Wait for every active input. Handoffs and branch names pass to downstream agents. Worktrees stay separate.",
                ),
                Kind::Start => note(
                    ui,
                    "Supply a task or pick a project to-do when starting a live run.",
                ),
                Kind::Branch => note(
                    ui,
                    "Wire an agent or command into this step. The top green port follows success. The lower red port follows failure.",
                ),
            }
            label(ui, "Connections");
            let mut remove = None;
            for (i, e) in g
                .edges
                .iter()
                .enumerate()
                .filter(|(_, e)| e.to == id || e.from == id)
            {
                let (dir, other) = if e.to == id {
                    ("From", e.from)
                } else if e.no {
                    ("Fail to", e.to)
                } else {
                    ("To", e.to)
                };
                ui.horizontal(|ui| {
                    if ui.small_button("×").on_hover_text("Disconnect").clicked() {
                        remove = Some(i);
                    }
                    ui.label(format!(
                        "{dir} {}",
                        short(&g.node(other).unwrap().title, 21)
                    ));
                });
            }
            if let Some(i) = remove {
                g.edges.remove(i);
            }
        } else if self.doc.selected.is_empty() {
            return;
        } else {
            note(ui, format!("{} steps selected", self.doc.selected.len()));
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Duplicate").clicked() {
                self.doc.duplicate();
                self.canvas.fit();
            }
            if ui.button("Delete").clicked() {
                self.doc.remove();
                self.canvas.wire = None;
            }
        });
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
    label(ui, "Execution");
    let old = n.options.mode;
    theme::combo_box(("mode", n.id))
        .width(ui.available_width())
        .selected_text(old.label())
        .show_ui(ui, |ui| {
            for mode in [Mode::Lightweight, Mode::Reader, Mode::Scoped, Mode::Session] {
                ui.selectable_value(&mut n.options.mode, mode, mode.label());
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
    note(
        ui,
        match n.options.mode {
            Mode::Session => "Interactive session in a private worktree. You approve its handoff.",
            Mode::Lightweight => {
                "One response from the task and handoffs. No checkout or sidebar session."
            }
            Mode::Reader => "One response from selected files. Cannot publish changes.",
            Mode::Scoped => {
                "Forkyard applies validated edits to selected paths. No shell in the checkout."
            }
        },
    );
}
fn agent_settings(ui: &mut Ui, n: &mut Node, upstream: &[Node], peers: &[Node]) {
    if n.reads_tree() {
        workspace_picker(ui, "Shared worktree", &mut n.source, upstream, true, None);
        if n.options.mode == Mode::Scoped {
            label(ui, "Read & write");
            ui.add(egui::TextEdit::singleline(&mut n.options.write).hint_text("src/ui, tests/ui"));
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
    let agents: Vec<_> = upstream.iter().filter(|s| s.kind == Kind::Agent).collect();
    if !upstream.is_empty() || !n.options.inputs.is_empty() || n.options.task_only {
        label(ui, "Inputs");
        if ui
            .checkbox(&mut n.options.task_only, "Omit upstream results")
            .changed()
        {
            n.options.inputs.clear();
        }
        if !n.options.task_only {
            note(
                ui,
                if n.options.inputs.is_empty() {
                    "All upstream results. Select outputs to narrow the input."
                } else {
                    "Only selected outputs plus the original task."
                },
            );
            for a in agents {
                let mut checked = n.options.inputs.contains_key(&a.id);
                if ui
                    .checkbox(&mut checked, a.display_title().as_ref())
                    .changed()
                {
                    if checked {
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
            if n.options
                .inputs
                .keys()
                .any(|id| !upstream.iter().any(|a| a.id == *id))
                && ui.button("Remove disconnected inputs").clicked()
            {
                n.options
                    .inputs
                    .retain(|id, _| upstream.iter().any(|a| a.id == *id));
            }
        }
    }
    if n.one_shot() {
        label(ui, "Output fields");
        ui.add(
            egui::TextEdit::multiline(&mut n.options.fields)
                .desired_rows(2)
                .hint_text("brief:string\nchecks:list"),
        );
        note(
            ui,
            "Blank for plain text. Types include string, list, number and boolean.",
        );
        if let Err(e) = n.options.output_schema() {
            ui.colored_label(theme::red(), e.to_string());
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
    }
}
