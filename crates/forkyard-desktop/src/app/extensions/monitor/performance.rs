use super::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::Path,
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Default)]
pub(super) struct Performance {
    pub tab: Tab,
    pub range: Option<u32>,
    pub sort: Order,
    collapsed: HashSet<u32>,
    history: VecDeque<Frame>,
    last_sample: Option<Instant>,
    cached: Option<Panel>,
    processes: Feed<Sample>,
    disk: Feed<Vec<(String, Option<u64>)>>,
}

struct Frame {
    at: Instant,
    cpu: u64,
    rss: u64,
    agents: HashMap<SessionId, Usage>,
}

#[derive(Default)]
struct Usage {
    cpu: f32,
    rss: u64,
    count: usize,
}

fn tenths(n: f32) -> u64 {
    (n * 10.).round() as u64
}
fn cpu_label(value: u64) -> String {
    format!("{:.1}%", value as f64 / 10.)
}

impl Frame {
    // Roll up the process tree just once per sample, independent of painting.
    fn capture(at: Instant, processes: &[Process]) -> Self {
        let mut frame = Self {
            at,
            cpu: 0,
            rss: 0,
            agents: HashMap::new(),
        };
        let mut cpu = 0.;
        for p in processes {
            cpu += p.cpu;
            frame.rss += p.memory;
            if p.owner.agent
                && let Some(id) = p.owner.session
            {
                let agent = frame.agents.entry(id).or_default();
                agent.count += 1;
                agent.cpu += p.cpu;
                agent.rss += p.memory;
            }
        }
        frame.cpu = tenths(cpu);
        frame
    }
}

struct Tool {
    name: String,
    count: usize,
    active: bool,
}

struct Sample {
    processes: Vec<Process>,
    agents: Vec<Agent>,
    available: Option<u64>,
    total: Option<u64>,
    memory: u64,
    cpus: usize,
    old_host: bool,
    tools_sampled: bool,
}

struct Agent {
    id: SessionId,
    title: String,
    provider: String,
    tools: Vec<Tool>,
    working: bool,
}

#[derive(Clone)]
struct Owner {
    session: Option<SessionId>,
    name: String,
    agent: bool,
}

struct Process {
    name: String,
    pid: u32,
    parent: Option<u32>,
    owner: Owner,
    cpu: f32,
    memory: u64,
}

fn app(name: &str) -> Owner {
    Owner {
        session: None,
        name: name.into(),
        agent: false,
    }
}

fn bytes(n: u64) -> String {
    let mut amount = n as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if amount < 1024. {
            break;
        }
        amount /= 1024.;
        unit = next;
    }
    format!("{amount:.1} {unit}")
}

fn metric(n: Option<u64>) -> String {
    n.map(bytes).unwrap_or_else(|| "—".into())
}

/// Resolve each process to its nearest known root so an agent, its shell
/// children and the containing session host never double-count one another.
fn owner(mut pid: u32, roots: &HashMap<u32, Owner>, parents: &HashMap<u32, u32>) -> Option<Owner> {
    for _ in 0..128 {
        if let Some(root) = roots.get(&pid) {
            return Some(root.clone());
        }
        pid = *parents.get(&pid)?;
    }
    None
}

fn sample(controller: &Controller, include_tools: bool) -> Box<dyn FnOnce() -> Sample + Send> {
    let root = controller.data_root.clone();
    let mut roots = HashMap::from([
        (std::process::id(), app("Desktop")),
        (controller.backend_pid, app("Backend")),
    ]);
    let runtime = &controller.runtime;
    let mut agents = vec![];
    let mut old_host = false;
    for session in &controller.workspace.sessions {
        let id = session.id;
        if !crate::session::activity::eligible(session) || !runtime.is_running(id) {
            continue;
        }
        let owner = Owner {
            session: Some(id),
            name: session.title.clone(),
            agent: true,
        };
        if let Some(pid) = runtime
            .consoles
            .get(&id)
            .filter(|c| c.is_alive())
            .and_then(|c| c.process_id)
        {
            roots.insert(pid, owner.clone());
        }
        if let Some(pid) = runtime.chat_state(id).and_then(|s| s.server_pid) {
            roots.insert(pid, owner);
        } else if session.provider == Provider::Codex {
            old_host = true;
        }
        agents.push(Agent {
            id,
            title: session.title.clone(),
            provider: session.provider.label().into(),
            tools: vec![],
            working: controller.activity(session).working,
        });
    }
    for (id, shell) in &runtime.shells {
        if let Some(pid) = shell.process_id.filter(|_| shell.is_alive()) {
            let session = controller.workspace.terminal_owner(*id);
            let title = controller
                .workspace
                .session(session)
                .map_or("Terminal", |s| &s.title);
            roots.insert(
                pid,
                Owner {
                    session: Some(session),
                    name: format!("Shell · {title}"),
                    agent: false,
                },
            );
        }
    }
    Box::new(move || {
        if let Ok(host) = forkyard_protocol::host::Client::read(&root) {
            roots.insert(host.pid(), app("Session host"));
        }
        let mut system = System::new();
        let refresh = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .without_tasks();
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
        system.refresh_memory();
        system.refresh_cpu_usage();
        if include_tools {
            for agent in &mut agents {
                agent.tools = tools(&root, agent.id, agent.working);
            }
        }
        // Process CPU is measured across two ticks, never from one cumulative reading.
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(600)));
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
        let parents = system
            .processes()
            .iter()
            .filter_map(|(pid, p)| Some((pid.as_u32(), p.parent()?.as_u32())))
            .collect();
        let mut processes = system
            .processes()
            .iter()
            .filter_map(|(pid, p)| {
                let pid = pid.as_u32();
                Some(Process {
                    pid,
                    owner: owner(pid, &roots, &parents)?,
                    parent: parents.get(&pid).copied(),
                    name: p.name().to_string_lossy().into_owned(),
                    cpu: p.cpu_usage(),
                    memory: p.memory(),
                })
            })
            .collect::<Vec<_>>();
        processes.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(a.pid.cmp(&b.pid)));
        Sample {
            processes,
            agents,
            memory: system.total_memory(),
            cpus: system.cpus().len(),
            old_host,
            tools_sampled: include_tools,
            available: fs2::available_space(&root).ok(),
            total: fs2::total_space(&root).ok(),
        }
    })
}

/// Inspect a bounded tail of the local event journal. Never show tool inputs,
/// shell arguments, prompts, or tool outputs in the process list.
fn tools(root: &Path, id: SessionId, working: bool) -> Vec<Tool> {
    let path = root
        .join("sessions")
        .join(id.to_string())
        .join("events.jsonl");
    let Some(lines) = tail(&path, 512 * 1024) else {
        return vec![];
    };
    tool_activity(&lines, working)
}

fn tool_activity(lines: &[u8], working: bool) -> Vec<Tool> {
    let mut calls = BTreeMap::new();
    let mut last = BTreeMap::new();
    for line in lines.split(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        if !line.contains("\"tool_") && !line.contains("\"turn_") {
            continue;
        }
        let Ok(event) = serde_json::from_str::<forkyard_agents::AgentEvent>(line) else {
            continue;
        };
        use forkyard_agents::AgentEventKind::*;
        match event.kind {
            ToolStarted { id, name, input } => {
                let tool = match input["type"].as_str() {
                    Some("mcpToolCall" | "dynamicToolCall") => {
                        input["tool"].as_str().unwrap_or(&name)
                    }
                    _ => &name,
                };
                let tool: String = tool.chars().filter(|c| !c.is_control()).take(64).collect();
                if calls.insert(id, tool.clone()).is_none() {
                    *last.entry(tool).or_insert(0usize) += 1;
                }
            }
            ToolFinished { id, .. } => {
                calls.remove(&id);
            }
            TurnFinished { .. } | TurnStarted => calls.clear(),
            _ => {}
        }
    }
    last.into_iter()
        .map(|(tool, count)| {
            let active = working && calls.values().any(|v| *v == tool);
            Tool {
                name: tool,
                count,
                active,
            }
        })
        .collect()
}

pub(super) fn tail(path: &Path, limit: u64) -> Option<Vec<u8>> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![];
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Build a time-aligned line with no interpolation across missing sessions.
/// Do not stretch a lone sample into an invented history.
fn series(
    history: &VecDeque<Frame>,
    range: u32,
    tone: Tone,
    read: impl Fn(&Frame) -> Option<u64>,
    label: fn(u64) -> String,
) -> Plot {
    let mut plot = Plot {
        points: vec![],
        maximum: 1,
        span_secs: 6,
        tone,
    };
    let Some(end) = history.back() else {
        return plot;
    };
    for frame in history.iter().rev() {
        let age_secs = end.at.saturating_duration_since(frame.at).as_secs() as u32;
        if age_secs > range {
            break;
        }
        let Some(value) = read(frame) else { break };
        plot.maximum = plot.maximum.max(value);
        plot.span_secs = plot.span_secs.max(age_secs);
        plot.points.push(Point {
            age_secs,
            value,
            label: label(value),
        });
    }
    plot.maximum = plot.maximum.saturating_add(plot.maximum / 7);
    plot.points.reverse();
    plot
}

fn process_rows(
    processes: &[Process],
    order: Order,
    collapsed: &HashSet<u32>,
) -> Vec<Record<Event>> {
    let mut rows = vec![];
    let tree = order == Order::Tree;
    let ids: HashSet<_> = processes.iter().map(|p| p.pid).collect();
    let mut children: HashMap<u32, Vec<_>> = HashMap::new();
    let mut roots = vec![];
    for p in processes {
        if tree
            && let Some(parent) = p.parent
            && ids.contains(&parent)
            && parent != p.pid
        {
            children.entry(parent).or_default().push(p);
        } else {
            roots.push(p);
        }
    }
    if order == Order::Memory {
        roots.sort_by_key(|p| std::cmp::Reverse(p.memory));
    }
    if tree {
        roots.sort_by_key(|p| p.pid);
        for group in children.values_mut() {
            group.sort_by_key(|p| p.pid);
        }
    }
    let mut pending: Vec<_> = roots.into_iter().rev().map(|p| (p, 0)).collect();
    while let Some((p, depth)) = pending.pop() {
        let expanded = children.get(&p.pid).map(|group| {
            if collapsed.contains(&p.pid) {
                return false;
            }
            pending.extend(group.iter().rev().map(|&p| (p, depth + 1)));
            true
        });
        let mut row = Record::new(
            vec![
                p.name.clone(),
                p.pid.to_string(),
                p.owner.name.clone(),
                format!("{:.1}%", p.cpu),
                bytes(p.memory),
            ],
            expanded.map(|_| Event::Branch(p.pid)),
        );
        if tree {
            row = row.mark(0, Mark::Branch { depth, expanded });
        }
        if p.owner.agent {
            row = row.mark(2, Mark::Badge(Tone::Violet));
        }
        rows.push(row);
    }
    rows
}

impl Performance {
    pub fn toggle(&mut self, pid: u32) {
        if !self.collapsed.remove(&pid) {
            self.collapsed.insert(pid);
        }
    }
    pub fn refresh(&mut self) {
        self.processes.last = None;
        if self.tab == Tab::Storage {
            self.disk.last = None;
        }
    }

    fn remember(&mut self) {
        let (Some(at), Some(sample)) = (self.processes.last, &self.processes.result) else {
            return;
        };
        if self.last_sample == Some(at) {
            return;
        }
        if self
            .last_sample
            .is_some_and(|last| at.saturating_duration_since(last) > Duration::from_secs(10))
        {
            self.history.clear();
        }
        self.last_sample = Some(at);
        self.history
            .retain(|f| at.saturating_duration_since(f.at) <= Duration::from_secs(300));
        self.history
            .push_back(Frame::capture(at, &sample.processes));
        self.collapsed
            .retain(|id| sample.processes.iter().any(|p| p.pid == *id));
    }

    pub fn invalidate(&mut self) {
        self.cached = None;
    }

    pub fn view(&mut self, ctx: &egui::Context, controller: &Controller) -> &Panel {
        // Reuse plots and sorted rows on hover, scroll and unrelated repaints.
        let revision = |s: &Self| (s.processes.last, s.disk.last, s.disk.pending.is_some());
        let before = revision(self);
        self.processes
            .tick(ctx, 2, |_| sample(controller, self.tab == Tab::Tools));
        self.remember();
        if self.tab == Tab::Storage {
            self.disk.tick(ctx, 300, |_| {
                let root = controller.data_root.clone();
                Box::new(move || {
                    [
                        ("Worktrees", "worktrees"),
                        ("Session logs and history", "sessions"),
                        ("Merge queue", "merge-queue"),
                        ("Backend builds", "backend/builds"),
                        ("Session host builds", "session-host/builds"),
                    ]
                    .into_iter()
                    .map(|(label, path)| {
                        let dir = root.join(path);
                        let size = if matches!(dir.try_exists(), Ok(false)) {
                            Some(0)
                        } else {
                            crate::settings::allocated_bytes(&dir)
                        };
                        (label.into(), size)
                    })
                    .collect()
                })
            });
        }
        if before != revision(self) || self.cached.is_none() {
            self.cached = Some(self.panel());
        }
        self.cached.as_ref().unwrap()
    }

    /// Only the development gallery supplies a workspace here. No sampler runs.
    pub(super) fn preview(&mut self, sessions: &[forkyard_core::Session]) -> Panel {
        if self.processes.result.is_none() {
            let start = Instant::now();
            let agents: Vec<_> = sessions
                .iter()
                .take(5)
                .enumerate()
                .map(|(i, s)| Agent {
                    id: s.id,
                    title: s.title.clone(),
                    provider: s.provider.label().into(),
                    working: i != 1,
                    tools: vec![Tool {
                        name: ["Run command", "Read", "Edit", "Web search", "Write"][i].into(),
                        count: 15 - i * 3,
                        active: i % 2 == 0,
                    }],
                })
                .collect();
            let mut processes = vec![];
            for n in 0..=100 {
                processes = agents
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let wave = ((n * 7 + i * 3) as f32 * 0.13).sin();
                        Process {
                            pid: 100 + i as u32,
                            parent: None,
                            name: a.provider.clone(),
                            owner: Owner {
                                session: Some(a.id),
                                name: a.title.clone(),
                                agent: true,
                            },
                            cpu: (12. + wave * 10.) * (5 - i) as f32 / 2.,
                            memory: ((270. + wave * 35. + (n * 2) as f32)
                                * (5 - i) as f32
                                * 524288.) as u64,
                        }
                    })
                    .collect();
                self.history.push_back(Frame::capture(
                    start + Duration::from_secs(3 * n as u64),
                    &processes,
                ));
            }
            self.processes.result = Some(Sample {
                agents,
                processes,
                available: Some(135 << 30),
                total: Some(512 << 30),
                memory: 32 << 30,
                cpus: 12,
                old_host: false,
                tools_sampled: true,
            });
            self.disk.result = Some(vec![
                ("Worktrees".into(), Some(16 << 30)),
                ("Session logs".into(), Some(4 << 30)),
                ("Builds".into(), Some(3 << 30)),
            ]);
        }
        self.panel()
    }

    fn panel(&self) -> Panel {
        let range = self.range.unwrap_or(60);
        let Some((data, frame)) = self.processes.result.as_ref().zip(self.history.back()) else {
            return Panel::Column(vec![Panel::Header {
                title: "Performance".into(),
                caption: "Sampling CPU and memory…".into(),
                controls: vec![],
            }]);
        };
        let working = data.agents.iter().filter(|a| a.working).count();
        let mut body = vec![Panel::Header {
            title: "Performance".into(),
            caption: format!(
                "{} running agents   ·   {working} working   ·   {} processes   ·   {} disk free",
                data.agents.len(),
                data.processes.len(),
                metric(data.available)
            ),
            controls: vec![Panel::Choice {
                selected: Event::Range(range),
                options: vec![
                    ("1 min".into(), Event::Range(60)),
                    ("5 min".into(), Event::Range(300)),
                ],
            }],
        }];
        let cpu = series(&self.history, range, Tone::Live, |s| Some(s.cpu), cpu_label);
        let mem = series(&self.history, range, Tone::Violet, |s| Some(s.rss), bytes);
        let peak = |plot: &Plot| {
            format!(
                "Peak {}",
                plot.points
                    .iter()
                    .max_by_key(|v| v.value)
                    .map_or("—", |v| &v.label)
            )
        };
        body.push(Panel::Charts(vec![
            Chart {
                label: "Forkyard CPU".into(),
                value: cpu_label(frame.cpu),
                peak: peak(&cpu),
                detail: format!("100% = 1 core  ·  {} cores", data.cpus),
                plot: cpu,
            },
            Chart {
                label: "Resident memory".into(),
                value: bytes(frame.rss),
                peak: peak(&mem),
                detail: format!("of {} installed", bytes(data.memory)),
                plot: mem,
            },
        ]));
        body.push(Panel::Tabs {
            selected: Event::Tab(self.tab),
            aside: match self.tab {
                Tab::Agents | Tab::Processes => Some(Box::new(
                    self.order_control(self.tab == Tab::Processes || data.agents.is_empty()),
                )),
                Tab::Storage => Some(Box::new(refresh(self.disk.pending.is_some()))),
                Tab::Tools => None,
            },
            options: [
                ("Running agents", Tab::Agents),
                ("All processes", Tab::Processes),
                ("Tool activity", Tab::Tools),
                ("Storage", Tab::Storage),
            ]
            .into_iter()
            .map(|(n, t)| (n.into(), Event::Tab(t)))
            .collect(),
        });
        match self.tab {
            Tab::Agents if !data.agents.is_empty() => {
                let mut agents = data
                    .agents
                    .iter()
                    .map(|a| (a, frame.agents.get(&a.id)))
                    .collect::<Vec<_>>();
                agents.sort_by(|(_, a), (_, b)| match self.sort {
                    Order::Memory => b.map_or(0, |m| m.rss).cmp(&a.map_or(0, |m| m.rss)),
                    _ => b.map_or(0., |m| m.cpu).total_cmp(&a.map_or(0., |m| m.cpu)),
                });
                let rows = agents
                    .into_iter()
                    .map(|(a, usage)| {
                        let cpu = series(
                            &self.history,
                            range,
                            Tone::Live,
                            |s| s.agents.get(&a.id).map(|m| tenths(m.cpu)),
                            |_| String::new(),
                        );
                        Record::new(
                            vec![
                                a.title.clone(),
                                if a.working { "Working" } else { "Idle" }.into(),
                                usage.map_or_else(|| "—".into(), |m| cpu_label(tenths(m.cpu))),
                                metric(usage.map(|m| m.rss)),
                                usage.map_or(0, |m| m.count).to_string(),
                            ],
                            Some(Event::Open(a.id)),
                        )
                        .mark(
                            0,
                            Mark::Avatar {
                                id: a.id,
                                subtitle: a.provider.clone(),
                            },
                        )
                        .mark(
                            1,
                            Mark::Badge(if a.working { Tone::Live } else { Tone::Muted }),
                        )
                        .mark(2, Mark::Spark(cpu))
                    })
                    .collect();
                body.push(table(
                    &[
                        ("Session", 255),
                        ("State", 112),
                        ("CPU", 155),
                        ("Memory", 105),
                        ("Procs", 60),
                    ],
                    rows,
                ));
                if data.old_host {
                    body.push(Panel::Label("Older session host. Codex servers are included under Session host until you restart it when idle.".into()));
                }
            }
            Tab::Agents | Tab::Processes => {
                if self.tab == Tab::Agents {
                    body.push(Panel::Label(
                        "No running agents. Showing all Forkyard processes.".into(),
                    ));
                }
                body.push(table(
                    &[
                        ("Process", 230),
                        ("PID", 75),
                        ("Owner", 190),
                        ("CPU", 85),
                        ("Memory", 105),
                    ],
                    process_rows(&data.processes, self.sort, &self.collapsed),
                ));
                body.push(Panel::Label("Includes the desktop, backend, session host and their children. Shared memory can count toward multiple processes.".into()));
            }
            Tab::Tools if !data.tools_sampled && !data.agents.is_empty() => {
                body.push(Panel::Label("Reading recent tool calls…".into()));
            }
            Tab::Tools => {
                let mut tools = data
                    .agents
                    .iter()
                    .flat_map(|a| a.tools.iter().map(move |t| (a, t)))
                    .collect::<Vec<_>>();
                tools.sort_by_key(|(_, t)| (!t.active, std::cmp::Reverse(t.count)));
                let maximum = tools.iter().map(|(_, t)| t.count).max().unwrap_or(1);
                let rows: Vec<_> = tools
                    .into_iter()
                    .map(|(a, t)| {
                        Record::new(
                            vec![
                                a.title.clone(),
                                t.name.clone(),
                                if t.active { "Active" } else { "Recent" }.into(),
                                t.count.to_string(),
                            ],
                            Some(Event::Open(a.id)),
                        )
                        .keyed(t.name.clone())
                        .mark(
                            0,
                            Mark::Avatar {
                                id: a.id,
                                subtitle: a.provider.clone(),
                            },
                        )
                        .mark(
                            2,
                            Mark::Badge(if t.active { Tone::Live } else { Tone::Muted }),
                        )
                        .mark(
                            3,
                            Mark::Meter {
                                percent: (100 * t.count / maximum) as u8,
                                tone: Tone::Blue,
                            },
                        )
                    })
                    .collect();
                if rows.is_empty() {
                    body.push(Panel::Empty {
                        title: "No recent tool calls".into(),
                        detail: "Activity appears here when a running agent uses a tool.".into(),
                    });
                } else {
                    body.push(table(
                        &[
                            ("Session", 225),
                            ("Tool", 200),
                            ("Status", 100),
                            ("Calls", 145),
                        ],
                        rows,
                    ));
                    body.push(Panel::Label("Counts use the latest 512 KiB of each session log. Active calls are awaiting a result.".into()));
                }
            }
            Tab::Storage => {
                if let Some(sizes) = &self.disk.result {
                    let total = sizes.iter().filter_map(|(_, size)| *size).sum::<u64>();
                    let parts = sizes
                        .iter()
                        .zip([
                            Tone::Violet,
                            Tone::Live,
                            Tone::Blue,
                            Tone::Waiting,
                            Tone::Orange,
                        ])
                        .map(|((name, size), tone)| Part {
                            name: name.clone(),
                            amount: size.unwrap_or(0),
                            label: metric(*size),
                            tone,
                        })
                        .collect();
                    body.push(Panel::Breakdown {
                        title: "Forkyard folders".into(),
                        total: bytes(total),
                        parts,
                    });
                    body.push(Panel::Label(format!("{} free of {} on the data volume. Shared files may count more than once. See Settings → Worktrees for individual checkouts.",metric(data.available),metric(data.total))));
                } else {
                    body.push(Panel::Label(
                        "Measuring storage… Large worktrees can take a moment.".into(),
                    ));
                }
            }
        }
        Panel::Column(body)
    }

    fn order_control(&self, tree: bool) -> Panel {
        let mut options = vec![
            ("Highest CPU".into(), Event::Order(Order::Cpu)),
            ("Most memory".into(), Event::Order(Order::Memory)),
        ];
        if tree {
            options.push(("Process tree".into(), Event::Order(Order::Tree)));
        }
        Panel::Choice {
            selected: Event::Order(if !tree && self.sort == Order::Tree {
                Order::Cpu
            } else {
                self.sort
            }),
            options,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_agents::{AgentEvent, AgentEventKind::*};
    use serde_json::json;

    #[test]
    fn samples_roll_up_children_once_and_restart_after_a_gap() {
        let id = SessionId::new_v4();
        let agent = Owner {
            session: Some(id),
            name: "Agent".into(),
            agent: true,
        };
        let process = |pid, parent, owner, cpu| Process {
            name: format!("process {pid}"),
            pid,
            parent,
            owner,
            cpu,
            memory: 100,
        };
        let processes = vec![
            process(3, Some(2), agent.clone(), 20.),
            process(2, Some(1), agent, 12.5),
            process(1, None, app("Host"), 2.),
        ];
        let rows = process_rows(&processes, Order::Tree, &HashSet::new());
        assert_eq!(
            rows.iter().map(|r| r.cells[1].as_str()).collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        assert_eq!(rows[1].action, Some(Event::Branch(2)));
        let mut perf = Performance::default();
        perf.toggle(2);
        assert_eq!(
            process_rows(&processes, Order::Tree, &perf.collapsed).len(),
            2
        );
        perf.processes.result = Some(Sample {
            agents: vec![],
            processes,
            available: None,
            total: None,
            memory: 1000,
            cpus: 2,
            old_host: false,
            tools_sampled: true,
        });
        let start = Instant::now();
        for seconds in [0, 2, 2, 4] {
            perf.processes.last = Some(start + Duration::from_secs(seconds));
            perf.remember();
        }
        let frame = perf.history.back().unwrap();
        assert_eq!((frame.cpu, frame.rss), (345, 300));
        let usage = &frame.agents[&id];
        assert_eq!((usage.cpu, usage.rss, usage.count), (32.5, 200, 2));
        let plot = series(&perf.history, 3, Tone::Live, |s| Some(s.cpu), cpu_label);
        assert_eq!(plot.points.len(), 2);
        assert_eq!(plot.points[0].age_secs, 2);
        assert_eq!(plot.points[1].label, "34.5%");
        perf.processes.last = Some(start + Duration::from_secs(20));
        perf.remember();
        assert_eq!(perf.history.len(), 1);
    }

    #[test]
    fn cpu_and_memory_belong_to_the_nearest_known_root() {
        let mut roots = HashMap::from([(1, app("Host")), (3, app("Agent")), (7, app("Shell"))]);
        let parents = HashMap::from([
            (2, 1),
            (3, 2),
            (4, 3),
            (5, 4),
            (7, 2),
            (8, 7),
            (9, 10),
            (10, 9),
        ]);
        assert_eq!(owner(5, &roots, &parents).unwrap().name, "Agent");
        assert_eq!(owner(8, &roots, &parents).unwrap().name, "Shell");
        assert_eq!(owner(2, &roots, &parents).unwrap().name, "Host");
        assert!(owner(6, &roots, &parents).is_none());
        assert!(owner(9, &roots, &parents).is_none());
        roots.remove(&3);
        assert_eq!(owner(5, &roots, &parents).unwrap().name, "Host");
    }

    #[test]
    fn journal_tracks_open_calls_without_exposing_arguments_or_recounting_completion() {
        let id = SessionId::new_v4();
        let line = |kind| {
            serde_json::to_string(&AgentEvent {
                id: "event".into(),
                session_id: id,
                kind,
                raw: json!(null),
            })
            .unwrap()
        };
        let start = line(ToolStarted {
            id: "a".into(),
            name: "Use tool".into(),
            input: json!({"type":"mcpToolCall","tool":"inspect","arguments":"private"}),
        });
        let finish = line(ToolFinished {
            id: "a".into(),
            success: true,
            output: json!("private"),
        });
        let run = line(ToolStarted {
            id: "b".into(),
            name: "Run command".into(),
            input: json!({"command":"private"}),
        });
        let mut log = format!("partial\n{start}\n{start}\n{finish}\n{run}\n");
        let calls = tool_activity(log.as_bytes(), true);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "Run command");
        assert!(calls[0].active);
        assert_eq!(calls[1].name, "inspect");
        assert_eq!(calls[1].count, 1);
        assert!(!calls[1].active);
        assert!(!tool_activity(log.as_bytes(), false)[0].active);
        log.push_str(&line(TurnFinished { summary: None }));
        assert!(!tool_activity(log.as_bytes(), true)[0].active);
    }
}
