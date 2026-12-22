//! Running a project's saved commands in a session's working folder.
//!
//! A run is a terminal tab of its own, named after the command: a new shell
//! with the command typed into it once its prompt is up. The session host
//! already starts shells and takes pasted text, so one from before this
//! feature runs commands too.
//!
//! A command is running while its shell has a program in the foreground. The
//! shell stays open afterwards, on what the command printed, and its tab then
//! counts as finished.
use crate::controller::Controller;
use alacritty_terminal::term::TermMode;
use anyhow::{Context, Result};
use forkyard_core::{ProjectCommand, ProjectId, Session, SessionId, SessionTerminal};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// How long a shell may take to start before its command is given up on.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the command's earlier run is given to stop and let go of what the
/// new one needs, such as a port.
const STOP_TIMEOUT: Duration = Duration::from_secs(4);
/// A shell that never says its prompt is up is taken to be ready once it has
/// printed something and then nothing more for this long.
const QUIET: Duration = Duration::from_millis(700);
/// After this the command is typed whatever the shell has shown.
const READY_TIMEOUT: Duration = Duration::from_secs(8);
/// How often the shells of command tabs are asked whether they still run something.
const ACTIVITY_INTERVAL: Duration = Duration::from_secs(1);

/// A command waiting to be typed into the shell that was started for it.
pub(crate) struct PendingRun {
    terminal: Uuid,
    name: String,
    line: String,
    /// The tab of the command's earlier run, which is being stopped.
    replaced: Option<Uuid>,
    started: Instant,
    /// The shell's screen revision and when it last changed.
    output: Option<(u64, Instant)>,
}

enum Step {
    Wait,
    /// The command was typed into its shell.
    Typed,
    /// There is no longer a tab to type it into.
    Gone,
    Failed(String),
}

/// Which command tabs still have their command running.
#[derive(Default)]
pub(crate) struct CommandActivity {
    /// The tabs whose shell has a program in its foreground.
    busy: HashSet<Uuid>,
    /// The check under way, if one is.
    check: Option<Check>,
    checked: Option<Instant>,
}

/// One round of asking the shells of command tabs what they run.
struct Check {
    /// The tab of each shell that was asked.
    asked: HashMap<u32, Uuid>,
    /// Where the shells found running a program arrive.
    answer: mpsc::Receiver<HashSet<u32>>,
}

/// The shells among these that have handed their terminal to a program. A
/// shell leads a process group of its own and gives each command it runs
/// another, which holds the terminal until the command ends.
#[cfg(unix)]
fn shells_running_a_program(shells: &[u32]) -> Option<HashSet<u32>> {
    let ps = if std::path::Path::new("/bin/ps").exists() {
        "/bin/ps"
    } else {
        "ps"
    };
    let shells = shells
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let output = std::process::Command::new(ps)
        .args(["-o", "pid=,pgid=,tpgid=", "-p", &shells])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    Some(foreground_programs(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

#[cfg(not(unix))]
fn shells_running_a_program(_shells: &[u32]) -> Option<HashSet<u32>> {
    None
}

/// Reads `ps -o pid=,pgid=,tpgid=`: the processes whose terminal is held by
/// a process group other than their own.
#[cfg(unix)]
fn foreground_programs(listing: &str) -> HashSet<u32> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(str::parse::<i64>);
            let process = fields.next()?.ok()?;
            let group = fields.next()?.ok()?;
            let foreground = fields.next()?.ok()?;
            (foreground > 0 && foreground != group)
                .then(|| u32::try_from(process).ok())
                .flatten()
        })
        .collect()
}

impl Controller {
    pub fn set_project_commands(
        &mut self,
        project: ProjectId,
        commands: &[ProjectCommand],
        default: Option<Uuid>,
    ) -> Result<()> {
        self.commit(|state| state.set_project_commands(project, commands, default))
    }

    /// Start one of the session's project's commands in the session's working
    /// folder, and return its terminal tab. A tab left by an earlier run of
    /// the same command in this session is closed first, so a server is
    /// restarted and not started twice.
    pub fn run_command(&mut self, session: SessionId, command: Uuid) -> Result<Uuid> {
        let folder = self.terminal_folder(session)?;
        let project = self.workspace.session(session)?.project_id;
        let command = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == project)
            .and_then(|p| p.commands.iter().find(|c| c.id == command))
            .cloned()
            .context("This command is no longer on the project's list")?;
        let replaced = self
            .workspace
            .session_terminals(session)
            .find(|tab| tab.command == Some(command.id))
            .map(|tab| tab.id);
        if let Some(earlier) = replaced {
            self.close_terminal(session, earlier)?;
        }
        let id = Uuid::new_v4();
        // As for any terminal tab: its owner is saved before its shell starts.
        self.commit(|state| {
            state.terminals.push(SessionTerminal {
                id,
                session,
                title: command.name.clone(),
                closed: false,
                command: Some(command.id),
            });
            Ok(())
        })?;
        if let Err(error) = self.runtime.start_shell(id, &folder) {
            // Nothing will be typed, so leave no tab that looks like a run.
            let _ = self.close_terminal(session, id);
            return Err(error.context(format!("Could not open a terminal for {}", command.name)));
        }
        self.command_runs.push(PendingRun {
            terminal: id,
            name: command.name,
            line: command.command,
            replaced,
            started: Instant::now(),
            output: None,
        });
        Ok(id)
    }

    /// Type each waiting command once its shell is ready for it, and keep
    /// up with which commands are still running.
    pub(crate) fn poll_command_runs(&mut self) {
        let now = Instant::now();
        if !self.command_runs.is_empty() {
            let mut waiting = vec![];
            for mut run in std::mem::take(&mut self.command_runs) {
                match self.command_run_step(&mut run, now) {
                    Step::Wait => waiting.push(run),
                    Step::Typed => {
                        // Running from now on. A check that began before the
                        // command did would say otherwise, so start over.
                        let activity = &mut self.command_activity;
                        activity.busy.insert(run.terminal);
                        activity.check = None;
                        activity.checked = Some(now);
                    }
                    Step::Gone => {}
                    Step::Failed(reason) => {
                        self.notice = Some(format!("{} was not started: {reason}", run.name));
                    }
                }
            }
            self.command_runs = waiting;
        }
        self.poll_command_activity(now);
    }

    /// Ask the shells of command tabs, now and then, whether each still runs
    /// something. The asking happens on a thread of its own, so a slow answer
    /// holds nothing up.
    fn poll_command_activity(&mut self, now: Instant) {
        let finished = match &self.command_activity.check {
            Some(check) => match check.answer.try_recv() {
                Ok(running) => Some(Some(running)),
                Err(mpsc::TryRecvError::Empty) => None,
                // The shells could not be asked: leave each tab as it was.
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            },
            None => None,
        };
        if let Some(running) = finished {
            let check = self.command_activity.check.take().expect("check finished");
            for (shell, tab) in check.asked {
                match &running {
                    Some(running) if running.contains(&shell) => {
                        self.command_activity.busy.insert(tab);
                    }
                    Some(_) => {
                        self.command_activity.busy.remove(&tab);
                    }
                    None => {}
                }
            }
        }
        if self.command_activity.check.is_some()
            || self
                .command_activity
                .checked
                .is_some_and(|checked| now.duration_since(checked) < ACTIVITY_INTERVAL)
        {
            return;
        }
        self.command_activity.checked = Some(now);
        let shells: HashMap<u32, Uuid> = self
            .workspace
            .terminals
            .iter()
            .filter(|tab| tab.command.is_some() && !tab.closed)
            .filter_map(|tab| {
                let shell = self.runtime.shells.get(&tab.id)?;
                Some((shell.process_id.filter(|_| shell.is_alive())?, tab.id))
            })
            .collect();
        let activity = &mut self.command_activity;
        activity
            .busy
            .retain(|tab| shells.values().any(|open| open == tab));
        // Where a shell cannot be asked what it runs, its open tab counts.
        if shells.is_empty() || !cfg!(unix) {
            return;
        }
        let (send, answer) = mpsc::channel();
        let pids = shells.keys().copied().collect::<Vec<_>>();
        std::thread::spawn(move || {
            if let Some(running) = shells_running_a_program(&pids) {
                let _ = send.send(running);
            }
        });
        activity.check = Some(Check {
            asked: shells,
            answer,
        });
    }

    /// Whether the command a tab was opened for is starting or still going.
    pub(crate) fn command_is_running(&self, tab: Uuid) -> bool {
        if self.command_runs.iter().any(|run| run.terminal == tab) {
            return true;
        }
        let ran_a_command = self
            .workspace
            .terminals
            .iter()
            .any(|open| open.id == tab && !open.closed && open.command.is_some());
        let alive = self
            .runtime
            .shells
            .get(&tab)
            .is_some_and(|shell| shell.is_alive());
        // Only Unix shells are asked what they run. Elsewhere an open tab counts.
        ran_a_command && alive && (cfg!(not(unix)) || self.command_activity.busy.contains(&tab))
    }

    fn command_run_step(&self, run: &mut PendingRun, now: Instant) -> Step {
        // The tab was closed, or its session archived or deleted, meanwhile.
        if !self
            .workspace
            .terminals
            .iter()
            .any(|tab| tab.id == run.terminal && !tab.closed)
        {
            return Step::Gone;
        }
        let waited = now.duration_since(run.started);
        let alive = |id: &Uuid| self.runtime.shells.get(id).filter(|shell| shell.is_alive());
        if run.replaced.as_ref().and_then(alive).is_some() && waited < STOP_TIMEOUT {
            return Step::Wait;
        }
        let Some(shell) = alive(&run.terminal) else {
            return if waited < START_TIMEOUT {
                Step::Wait
            } else {
                Step::Failed("its terminal did not start".into())
            };
        };
        let Ok((at_prompt, printed, revision)) = shell.state.lock().map(|state| {
            (
                // Shells turn this on while they read a line, and off again
                // while a command runs: zsh, fish and current bash all do.
                state.term.mode().contains(TermMode::BRACKETED_PASTE),
                !state.contents().trim().is_empty(),
                state.revision,
            )
        }) else {
            return Step::Failed("its terminal is unavailable".into());
        };
        if run.output.is_none_or(|(seen, _)| seen != revision) {
            run.output = Some((revision, now));
        }
        let quiet = run
            .output
            .is_some_and(|(_, since)| now.duration_since(since) >= QUIET);
        // Typing ahead of the prompt would answer whatever the shell's own
        // startup asks, so wait for the prompt where the shell announces it.
        if !(at_prompt || (printed && quiet) || waited >= READY_TIMEOUT) {
            return Step::Wait;
        }
        match shell.paste(&run.line, true) {
            Ok(()) => Step::Typed,
            Err(error) => Step::Failed(format!("{error:#}")),
        }
    }

    /// What `forkyard list-run-commands` prints: the commands saved on the
    /// caller's project.
    pub(crate) fn run_command_listing(&self, actor: &Session) -> Value {
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == actor.project_id);
        let default = project
            .and_then(|p| p.default_command())
            .map(|command| command.id);
        let commands = project
            .into_iter()
            .flat_map(|p| &p.commands)
            .map(|command| {
                let mut value = json!({"name": command.name, "command": command.command});
                if Some(command.id) == default {
                    value["default"] = json!(true);
                }
                if self.running_tab(actor.id, command.id).is_some() {
                    value["running"] = json!(true);
                }
                value
            })
            .collect::<Vec<_>>();
        let instruction = if commands.is_empty() {
            "This project has no saved commands. The user adds them on the project's page in Forkyard, under Commands."
        } else {
            "Run `forkyard run-command NAME` to start one in your session's working folder, in a terminal tab the user can see. `running` marks a command that is still going in your session: running it again restarts it, and `forkyard stop-run-command NAME` stops it. Only the user adds and edits commands."
        };
        json!({"commands": commands, "instruction": instruction})
    }

    /// `forkyard run-command NAME`: start a command of the caller's project in
    /// the caller's own session.
    pub(crate) fn run_command_for_agent(&mut self, actor: &Session, name: &str) -> Result<Value> {
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == actor.project_id)
            .context("Project not found")?;
        let command = project.command_named(name).cloned().with_context(|| {
            let names = project
                .commands
                .iter()
                .map(|command| format!("{:?}", command.name))
                .collect::<Vec<_>>();
            if names.is_empty() {
                "This project has no saved commands. The user adds them on the project's page in Forkyard, under Commands".to_owned()
            } else {
                format!(
                    "This project has no command called {name:?}. Its commands are {}",
                    names.join(", ")
                )
            }
        })?;
        self.run_command(actor.id, command.id)?;
        Ok(json!({
            "status": "started",
            "name": command.name,
            "command": command.command,
            "instruction": format!(
                "It runs in your session's working folder, in a terminal tab named {:?} that the user can see. Forkyard does not send you its output, so check what it did yourself; `forkyard list-run-commands` marks it `running` until it ends. Run it again to restart it, and stop it with `forkyard stop-run-command` once you no longer need it.",
                command.name
            ),
        }))
    }

    /// `forkyard stop-run-command NAME`: stop a command going in the caller's
    /// own session, and close its tab.
    pub(crate) fn stop_command_for_agent(&mut self, actor: &Session, name: &str) -> Result<Value> {
        let command = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == actor.project_id)
            .and_then(|project| project.command_named(name))
            .cloned()
            .with_context(|| format!("This project has no command called {name:?}"))?;
        let tab = self
            .workspace
            .session_terminals(actor.id)
            .find(|tab| tab.command == Some(command.id))
            .map(|tab| tab.id);
        let Some(tab) = tab else {
            return Ok(json!({"status": "not_running", "name": command.name}));
        };
        self.close_terminal(actor.id, tab)?;
        Ok(json!({"status": "stopped", "name": command.name}))
    }

    /// The tab in which a session's run of a command is starting or still going.
    fn running_tab(&self, session: SessionId, command: Uuid) -> Option<Uuid> {
        self.workspace
            .session_terminals(session)
            .find(|tab| tab.command == Some(command) && self.command_is_running(tab.id))
            .map(|tab| tab.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;
    use forkyard_core::{Provider, SessionRole, SessionStatus, Store, Workspace};

    struct Fixture {
        controller: TestController,
        project: ProjectId,
        session: SessionId,
        folder: std::path::PathBuf,
        _directory: tempfile::TempDir,
    }

    fn worker(state: &mut Workspace, project: ProjectId, folder: &std::path::Path) -> SessionId {
        let session = state
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        state.session_mut(session).unwrap().working_directory = Some(folder.into());
        state.session_mut(session).unwrap().status = SessionStatus::Idle;
        session
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut state = Workspace::default();
        let project = state.add_project("Project", root.into(), "").unwrap();
        let folder = root.join("session-worktree");
        std::fs::create_dir(&folder).unwrap();
        let session = worker(&mut state, project, &folder);
        let controller =
            TestController::new(Store::new(root.join("workspace.json")), state, root).unwrap();
        Fixture {
            controller,
            project,
            session,
            folder,
            _directory: directory,
        }
    }

    fn command(name: &str, line: &str) -> ProjectCommand {
        ProjectCommand {
            id: Uuid::new_v4(),
            name: name.into(),
            command: line.into(),
        }
    }

    /// Keeps Forkyard polling, as the backend does, until the condition holds.
    fn wait(controller: &mut Controller, mut condition: impl FnMut(&Controller) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            controller.poll();
            if condition(controller) {
                return;
            }
            assert!(Instant::now() < deadline, "the command did not run in time");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn size(path: &std::path::Path) -> u64 {
        std::fs::metadata(path).map_or(0, |file| file.len())
    }

    fn tool(
        controller: &mut Controller,
        actor: SessionId,
        name: &str,
        arguments: Value,
    ) -> Result<Value> {
        let (reply, _) = std::sync::mpsc::channel();
        controller.handle_tool(&forkyard_protocol::tools::ControlCall {
            deadline: Instant::now() + Duration::from_secs(5),
            actor,
            tool: name.into(),
            arguments,
            reply,
        })
    }

    #[test]
    fn a_command_runs_in_a_tab_of_its_own_and_running_it_again_replaces_the_tab() {
        let mut f = fixture();
        let mark = command("Mark", "echo ran >> forkyard-command.txt");
        let other = command("Where", "pwd > forkyard-command-folder.txt");
        f.controller
            .set_project_commands(f.project, &[mark.clone(), other.clone()], None)
            .unwrap();
        let ran = f.folder.join("forkyard-command.txt");

        let first = f.controller.run_command(f.session, mark.id).unwrap();
        let tab = |controller: &Controller, id: Uuid| {
            controller
                .workspace
                .session_terminals(f.session)
                .find(|tab| tab.id == id)
                .cloned()
        };
        let opened = tab(&f.controller, first).unwrap();
        assert_eq!(opened.title, "Mark");
        assert_eq!(opened.command, Some(mark.id));
        wait(&mut f.controller, |_| size(&ran) > 0);
        let once = size(&ran);
        assert!(f.controller.command_runs.is_empty());
        // The shell stays open on what the command printed.
        assert!(f.controller.runtime.shells[&first].is_alive());

        // Another command gets a tab of its own, in the same folder.
        let second = f.controller.run_command(f.session, other.id).unwrap();
        let folder_file = f.folder.join("forkyard-command-folder.txt");
        wait(&mut f.controller, |_| {
            std::fs::read_to_string(&folder_file).is_ok_and(|text| text.ends_with('\n'))
        });
        assert_eq!(
            std::fs::read_to_string(&folder_file).unwrap().trim(),
            f.folder.canonicalize().unwrap().to_str().unwrap()
        );
        assert!(tab(&f.controller, first).is_some());

        // Running the first again closes its tab and starts it afresh.
        let again = f.controller.run_command(f.session, mark.id).unwrap();
        assert_ne!(again, first);
        assert!(tab(&f.controller, first).is_none());
        assert!(tab(&f.controller, second).is_some());
        assert_eq!(
            f.controller
                .workspace
                .session_terminals(f.session)
                .filter(|tab| tab.command == Some(mark.id))
                .count(),
            1
        );
        wait(&mut f.controller, |_| size(&ran) > once);
        wait(&mut f.controller, |controller| {
            !controller
                .runtime
                .shells
                .get(&first)
                .is_some_and(|shell| shell.is_alive())
        });

        // The tabs are saved like any other, with the command they ran.
        let restored = Store::new(f.controller.data_root.join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(
            restored
                .session_terminals(f.session)
                .map(|tab| (tab.id, tab.command))
                .collect::<Vec<_>>(),
            vec![(second, Some(other.id)), (again, Some(mark.id))]
        );
        f.controller.shutdown().unwrap();
    }

    #[test]
    fn a_command_counts_as_running_until_it_ends_or_its_tab_is_closed() {
        let mut f = fixture();
        let quick = command("Build", "echo built >> forkyard-built.txt");
        let server = command("Dev server", "echo up >> forkyard-up.txt; sleep 300");
        f.controller
            .set_project_commands(f.project, &[quick.clone(), server.clone()], None)
            .unwrap();
        // Nothing runs in a terminal the user opened themselves.
        let plain = f.controller.new_terminal(f.session).unwrap();
        assert!(!f.controller.command_is_running(plain));

        // Running from the moment it is asked for, before its shell is ready.
        let build = f.controller.run_command(f.session, quick.id).unwrap();
        let serve = f.controller.run_command(f.session, server.id).unwrap();
        assert!(f.controller.command_is_running(build));
        assert!(f.controller.command_is_running(serve));
        wait(&mut f.controller, |_| {
            size(&f.folder.join("forkyard-built.txt")) > 0
                && size(&f.folder.join("forkyard-up.txt")) > 0
        });

        // The command that ended is finished, though its tab stays open on
        // what it printed. The server is still going.
        if cfg!(unix) {
            wait(&mut f.controller, |controller| {
                !controller.command_is_running(build)
            });
        }
        assert!(f.controller.runtime.shells[&build].is_alive());
        let checked = Instant::now();
        wait(&mut f.controller, |_| {
            checked.elapsed() > ACTIVITY_INTERVAL * 2
        });
        assert!(f.controller.command_is_running(serve));
        assert!(!f.controller.command_is_running(plain));

        // Closing its tab stops it.
        f.controller.close_terminal(f.session, serve).unwrap();
        assert!(!f.controller.command_is_running(serve));
        wait(&mut f.controller, |controller| {
            !controller
                .runtime
                .shells
                .get(&serve)
                .is_some_and(|shell| shell.is_alive())
        });
        assert!(!f.controller.command_is_running(serve));
        f.controller.shutdown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_is_running_a_program_when_another_process_group_holds_its_terminal() {
        // Process, its group, and the group in the foreground of its terminal.
        let listing = "  501   501   501\n 7402  7402  7419\n   88    88     0\n 9000  9000    -1\nnot a process\n";
        assert_eq!(foreground_programs(listing), HashSet::from([7402]));
        assert!(foreground_programs("").is_empty());
        // This test has no shell of its own to ask about; asking still answers.
        assert!(shells_running_a_program(&[std::process::id()]).is_some());
    }

    #[test]
    fn a_command_runs_only_in_a_ready_session_of_its_own_project() {
        let mut f = fixture();
        let mark = command("Mark", "echo ran");
        f.controller
            .set_project_commands(f.project, std::slice::from_ref(&mark), None)
            .unwrap();
        let elsewhere = f.controller.data_root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let (other_project, outsider) = f
            .controller
            .commit(|state| {
                let project = state.add_project("Other", elsewhere.clone(), "")?;
                Ok((project, worker(state, project, &elsewhere)))
            })
            .unwrap();
        assert!(f.controller.run_command(outsider, mark.id).is_err());
        assert!(f.controller.run_command(f.session, Uuid::new_v4()).is_err());
        assert!(f.controller.run_command(Uuid::new_v4(), mark.id).is_err());
        // A refused run leaves no tab behind.
        assert!(f.controller.workspace.terminals.is_empty());
        assert!(f.controller.command_runs.is_empty());

        // Closing the tab before its shell is ready drops the command.
        let tab = f.controller.run_command(f.session, mark.id).unwrap();
        f.controller.close_terminal(f.session, tab).unwrap();
        f.controller.poll();
        assert!(f.controller.command_runs.is_empty());

        f.controller.archive_session(f.session).unwrap();
        assert!(f.controller.run_command(f.session, mark.id).is_err());
        assert!(
            f.controller
                .set_project_commands(other_project, &[command("Mark", "true")], None)
                .is_ok(),
            "Each project has its own names"
        );
        f.controller.shutdown().unwrap();
    }

    #[test]
    fn agents_list_their_projects_commands_and_start_them_by_name() {
        let mut f = fixture();
        let listing = tool(&mut f.controller, f.session, "list_run_commands", json!({})).unwrap();
        assert_eq!(listing["commands"], json!([]));
        assert!(
            listing["instruction"]
                .as_str()
                .unwrap()
                .contains("no saved commands")
        );
        let error = tool(
            &mut f.controller,
            f.session,
            "run_command",
            json!({"name":"Dev"}),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("no saved commands"),
            "{error:#}"
        );

        let dev = command(
            "Dev server",
            "echo dev >> forkyard-agent-command.txt; sleep 300",
        );
        let test = command("Test", "echo test");
        f.controller
            .set_project_commands(f.project, &[dev.clone(), test.clone()], Some(test.id))
            .unwrap();
        let listing = tool(&mut f.controller, f.session, "list_run_commands", json!({})).unwrap();
        assert_eq!(
            listing["commands"],
            json!([
                {"name":"Dev server","command":"echo dev >> forkyard-agent-command.txt; sleep 300"},
                {"name":"Test","command":"echo test","default":true},
            ])
        );
        let error = tool(
            &mut f.controller,
            f.session,
            "run_command",
            json!({"name":"Deploy"}),
        )
        .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("\"Dev server\", \"Test\""), "{error}");
        assert!(tool(&mut f.controller, f.session, "run_command", json!({})).is_err());

        // The name is matched whatever its case.
        let started = tool(
            &mut f.controller,
            f.session,
            "run_command",
            json!({"name":"dev SERVER"}),
        )
        .unwrap();
        assert_eq!(started["status"], "started");
        assert_eq!(started["name"], "Dev server");
        let ran = f.folder.join("forkyard-agent-command.txt");
        wait(&mut f.controller, |_| size(&ran) > 0);
        // It is listed as running for as long as it goes on.
        for _ in 0..2 {
            let listing =
                tool(&mut f.controller, f.session, "list_run_commands", json!({})).unwrap();
            assert_eq!(listing["commands"][0]["running"], true);
            assert!(listing["commands"][1].get("running").is_none());
            let checked = Instant::now();
            wait(&mut f.controller, |_| {
                checked.elapsed() > ACTIVITY_INTERVAL * 2
            });
        }

        // The agent that started it can stop it, which closes its tab.
        let stop = |controller: &mut Controller, name: &str| {
            tool(
                controller,
                f.session,
                "stop_run_command",
                json!({"name": name}),
            )
        };
        let stopped = stop(&mut f.controller, "dev server").unwrap();
        assert_eq!(stopped, json!({"status":"stopped","name":"Dev server"}));
        assert_eq!(
            f.controller.workspace.session_terminals(f.session).count(),
            0
        );
        let listing = tool(&mut f.controller, f.session, "list_run_commands", json!({})).unwrap();
        assert!(listing["commands"][0].get("running").is_none());
        assert_eq!(
            stop(&mut f.controller, "Dev server").unwrap()["status"],
            "not_running"
        );
        assert!(stop(&mut f.controller, "Deploy").is_err());

        // No agent command writes the list, and a manager has no project's commands.
        for write in [
            "set_project_commands",
            "add_run_command",
            "delete_run_command",
        ] {
            assert!(tool(&mut f.controller, f.session, write, json!({"name":"Dev"})).is_err());
        }
        let manager = f
            .controller
            .commit(|state| {
                let id = state.create_session(
                    f.project,
                    "Manager",
                    "",
                    Provider::Codex,
                    SessionRole::Coordinator,
                )?;
                state.session_mut(id)?.status = SessionStatus::Idle;
                Ok(id)
            })
            .unwrap();
        for (name, arguments) in [
            ("list_run_commands", json!({})),
            ("run_command", json!({"name":"Test"})),
        ] {
            assert!(tool(&mut f.controller, manager, name, arguments).is_err());
        }
        f.controller.shutdown().unwrap();
    }
}
