//! Only public release builds check in the background. A source checkout
//! can look up releases manually but the updater never replaces it.
use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use semver::Version;
use serde::Deserialize;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};

pub const RELEASES: &str = "https://github.com/ehynds2077/forkyard-ai/releases";
const LATEST: &str = "https://api.github.com/repos/ehynds2077/forkyard-ai/releases/latest";
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[cfg(target_os = "macos")]
    assets: Vec<Asset>,
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
pub(super) struct Asset {
    name: String,
    state: String,
    pub size: u64,
    pub digest: Option<String>,
}

fn stable(tag: &str) -> Option<Version> {
    Version::parse(tag)
        .ok()
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
}

impl Release {
    fn upgrade(&self, current: &str) -> Result<Option<Version>> {
        if self.draft || self.prerelease {
            return Ok(None);
        }
        let version = self
            .tag_name
            .strip_prefix('v')
            .and_then(stable)
            .context("Unexpected Forkyard release tag")?;
        Ok((version > Version::parse(current)?).then_some(version))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Check,
    Open,
    Install,
    RefreshBackend,
    Automatic(bool),
}

pub struct View {
    pub title: String,
    pub detail: String,
    pub button: Option<(&'static str, Action)>,
    pub notify: bool,
    pub warning: bool,
}

pub(super) enum State {
    Idle,
    Checking,
    Current,
    Available(Version),
    #[cfg(target_os = "macos")]
    Downloading(Version, u64),
    #[cfg(target_os = "macos")]
    Verifying(Version),
    #[cfg(target_os = "macos")]
    Ready(super::macos::Package),
    Applying,
    #[cfg(target_os = "macos")]
    Restart(PathBuf),
    Failed(String),
}

pub struct Releases {
    root: PathBuf,
    pub packaged: bool,
    pub automatic: bool,
    state: State,
    events: Option<Receiver<State>>,
    next: Instant,
    report_failure: bool,
    dismissed: Option<String>,
    dismissed_backend: Option<String>,
    stale: Option<String>,
}

impl Releases {
    pub fn new(root: &Path, primary: bool) -> Self {
        let packaged = primary && option_env!("FORKYARD_RELEASE_BUILD") == Some("1");
        Self::with_channel(root, packaged)
    }

    fn with_channel(root: &Path, packaged: bool) -> Self {
        Self {
            root: root.to_owned(),
            packaged,
            automatic: packaged && !root.join("updates/manual").exists(),
            state: State::Idle,
            events: None,
            next: Instant::now() + Duration::from_secs(3),
            report_failure: false,
            dismissed: None,
            dismissed_backend: None,
            stale: None,
        }
    }

    pub fn installing(&self) -> bool {
        matches!(self.state, State::Applying)
    }

    pub fn poll(&mut self, backend: &str, replaced: bool) -> Option<PathBuf> {
        self.stale = (self.packaged
            && !replaced
            && stable(backend).is_some_and(|v| v < Version::parse(CURRENT).unwrap()))
        .then(|| backend.to_owned());
        while let Some(events) = &self.events {
            match events.try_recv() {
                #[cfg(target_os = "macos")]
                Ok(State::Restart(app)) => {
                    self.events = None;
                    self.state = State::Idle;
                    return Some(app);
                }
                Ok(state) => {
                    if matches!(state, State::Failed(_)) && self.downloading() {
                        // An actual release is available. Show the download failure even
                        // when the scheduled check that found it ran in the background.
                        self.report_failure = true;
                    }
                    self.state = state;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.installing()
                        || matches!(self.state, State::Checking)
                        || self.downloading()
                    {
                        self.state = State::Failed("The update task stopped. Try again.".into());
                    }
                    self.events = None;
                }
            }
        }
        if !replaced
            && self.automatic
            && self.events.is_none()
            && Instant::now() >= self.next
            && (!self.ready() || self.dismissed.is_some())
        {
            self.check(false);
        }
        None
    }

    fn start(
        &mut self,
        state: State,
        work: impl FnOnce(&Sender<State>) -> Result<State> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        self.events = Some(rx);
        self.state = state;
        std::thread::spawn(move || {
            let result = work(&tx).unwrap_or_else(|e| State::Failed(format!("{e:#}")));
            let _ = tx.send(result);
        });
    }

    fn check(&mut self, manual: bool) {
        self.next = Instant::now() + INTERVAL;
        self.report_failure = manual;
        if manual {
            self.dismissed = None;
        }
        let installable = self.packaged && cfg!(target_os = "macos");
        let root = self.root.clone();
        self.start(State::Checking, move |tx| {
            check_latest(&root, installable, tx)
        });
    }

    pub fn act(&mut self, action: Action) -> Result<()> {
        if let Action::Automatic(enabled) = action {
            ensure!(self.packaged, "Automatic updates require a release build");
            let marker = self.root.join("updates/manual");
            if enabled {
                if marker.try_exists()? {
                    fs::remove_file(marker)?;
                }
                self.next = Instant::now();
            } else {
                fs::create_dir_all(self.root.join("updates"))?;
                fs::write(marker, [])?;
            }
            self.automatic = enabled;
            return Ok(());
        }
        if action == Action::Open {
            open::that(format!("{RELEASES}/latest"))?;
            return Ok(());
        }
        ensure!(self.events.is_none(), "An update is already in progress");
        match action {
            Action::Check => self.check(true),
            Action::RefreshBackend if self.stale.is_some() => {
                let root = self.root.clone();
                self.report_failure = true;
                self.start(State::Applying, move |_| {
                    let previous = super::backend_ready(&root, CURRENT)?;
                    super::refresh_backend(&root, &std::env::current_exe()?, CURRENT, previous)?;
                    Ok(State::Idle)
                });
            }
            #[cfg(target_os = "macos")]
            Action::Install if self.packaged => {
                let State::Ready(package) = std::mem::replace(&mut self.state, State::Idle) else {
                    anyhow::bail!("Check for updates again before restarting")
                };
                let root = self.root.clone();
                self.report_failure = true;
                self.start(State::Applying, move |_| {
                    package.install(&root).map(State::Restart)
                });
            }
            _ => anyhow::bail!("This update is no longer available"),
        }
        Ok(())
    }

    pub fn dismiss(&mut self) {
        if self.show_backend() {
            self.dismissed_backend = self.stale.clone();
        } else {
            self.dismissed = Some(self.view().title);
        }
    }

    fn show_backend(&self) -> bool {
        self.stale.is_some()
            && self.events.is_none()
            && !self.ready()
            && !matches!(self.state, State::Failed(_) if self.report_failure)
    }

    fn ready(&self) -> bool {
        #[cfg(target_os = "macos")]
        if matches!(self.state, State::Ready(_)) {
            return true;
        }
        false
    }

    fn downloading(&self) -> bool {
        #[cfg(target_os = "macos")]
        if matches!(self.state, State::Downloading(..) | State::Verifying(_)) {
            return true;
        }
        false
    }

    pub fn view(&self) -> View {
        if self.show_backend() {
            return View {
                title: "Update the background service".into(),
                detail: format!(
                    "The backend is still on {}. Agents and terminals stay running.",
                    self.stale.as_deref().unwrap()
                ),
                button: Some(("Restart backend", Action::RefreshBackend)),
                notify: self.stale != self.dismissed_backend,
                warning: false,
            };
        }
        let check = Some(("Check for updates", Action::Check));
        let mut notify = false;
        let (title, detail, button) = match &self.state {
            State::Idle => (
                "Software updates".into(),
                if self.packaged {
                    "Check GitHub for stable releases."
                } else {
                    "This build is managed separately. Check GitHub for public releases."
                }
                .into(),
                check,
            ),
            State::Checking => (
                "Checking for updates…".into(),
                "Looking for the latest stable release.".into(),
                None,
            ),
            State::Current => (
                "You’re up to date".into(),
                format!("Forkyard {CURRENT} is the latest release."),
                check,
            ),
            State::Available(version) => {
                notify = true;
                (
                    format!("Forkyard {version} is available"),
                    "Open the release page to download it.".into(),
                    Some(("View release", Action::Open)),
                )
            }
            #[cfg(target_os = "macos")]
            State::Downloading(version, percent) => (
                format!("Downloading Forkyard {version}…"),
                format!("{percent}% downloaded"),
                None,
            ),
            #[cfg(target_os = "macos")]
            State::Verifying(version) => (
                format!("Verifying Forkyard {version}…"),
                "Checking the download and Apple signatures.".into(),
                None,
            ),
            #[cfg(target_os = "macos")]
            State::Ready(package) => {
                notify = true;
                (
                    format!("Forkyard {} is ready", package.version),
                    "Agents and terminals will keep running.".into(),
                    Some(("Restart & Update", Action::Install)),
                )
            }
            State::Applying => {
                notify = true;
                (
                    "Updating Forkyard…".into(),
                    "Please wait while the backend reconnects.".into(),
                    None,
                )
            }
            State::Failed(reason) => {
                notify = self.report_failure;
                let retry = if self.stale.is_some() {
                    Action::RefreshBackend
                } else {
                    Action::Check
                };
                (
                    "Update failed".into(),
                    reason.clone(),
                    Some(("Retry", retry)),
                )
            }
            #[cfg(target_os = "macos")]
            State::Restart(_) => unreachable!(),
        };
        View {
            notify: notify && (self.installing() || self.dismissed.as_ref() != Some(&title)),
            title,
            detail,
            button,
            warning: matches!(self.state, State::Failed(_)),
        }
    }
}

fn check_latest(_root: &Path, _installable: bool, _tx: &Sender<State>) -> Result<State> {
    let client = Client::builder()
        .user_agent(concat!("Forkyard/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()?;
    let response = client.get(LATEST).send()?.error_for_status()?;
    let release: Release = serde_json::from_reader(response.take(1024 * 1024))?;
    let Some(version) = release.upgrade(CURRENT)? else {
        return Ok(State::Current);
    };
    #[cfg(target_os = "macos")]
    if _installable
        && let Some(asset) = release
            .assets
            .iter()
            .find(|a| a.name == format!("Forkyard-{version}-macos.zip") && a.state == "uploaded")
    {
        return super::macos::prepare(_root, &client, version, asset, _tx).map(State::Ready);
    }
    Ok(State::Available(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        serde_json::from_value(serde_json::json!({
            "tag_name": tag, "draft": false, "prerelease": false, "assets": []
        }))
        .unwrap()
    }

    #[test]
    fn only_newer_stable_releases_are_offered() {
        assert_eq!(
            release("v0.10.0").upgrade("0.9.9").unwrap(),
            stable("0.10.0")
        );
        for tag in ["v0.9.9", "v0.9.8"] {
            assert!(release(tag).upgrade("0.9.9").unwrap().is_none());
        }
        for tag in ["v1.0.0-rc.1", "v1.0.0+foo", "v1.0.0/other", "latest"] {
            assert!(release(tag).upgrade("0.9.9").is_err());
        }
        let mut hidden = release("v1.0.0");
        hidden.draft = true;
        assert!(hidden.upgrade("0.9.9").unwrap().is_none());
        hidden.draft = false;
        hidden.prerelease = true;
        assert!(hidden.upgrade("0.9.9").unwrap().is_none());
    }

    #[test]
    fn preview_and_attached_windows_never_schedule_updates() {
        let mut updates = Releases::new(Path::new("."), false);
        updates.next = Instant::now();
        updates.poll("0.0.1", false);
        assert!(!updates.packaged && !updates.automatic && updates.events.is_none());
        assert!(!updates.view().notify);
        assert!(updates.act(Action::Automatic(true)).is_err());
        assert!(updates.act(Action::Install).is_err());
    }

    #[test]
    fn manual_checks_stay_available_after_opting_out() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut updates = Releases::with_channel(dir.path(), true);
        assert!(updates.automatic);
        updates.act(Action::Automatic(false))?;
        let mut updates = Releases::with_channel(dir.path(), true);
        assert!(!updates.automatic);
        assert_eq!(updates.view().button.unwrap().1, Action::Check);
        updates.act(Action::Automatic(true))?;
        assert!(Releases::with_channel(dir.path(), true).automatic);
        Ok(())
    }

    #[test]
    fn a_stale_backend_gets_a_separate_repair_action() {
        let dir = tempfile::tempdir().unwrap();
        let mut updates = Releases::with_channel(dir.path(), true);
        updates.poll("0.0.1", false);
        assert_eq!(updates.view().button.unwrap().1, Action::RefreshBackend);
        assert!(updates.view().notify);
        updates.dismiss();
        assert!(!updates.view().notify);
        updates.poll(CURRENT, false);
        assert_eq!(updates.view().button.unwrap().1, Action::Check);
        updates.poll("0.0.1", true);
        assert!(updates.stale.is_none());
    }

    #[test]
    fn later_is_specific_to_the_version_and_automatic_network_failures_are_quiet() {
        let mut updates = Releases::new(Path::new("."), false);
        updates.state = State::Available(stable("0.9.8").unwrap());
        assert!(updates.view().notify);
        updates.dismiss();
        assert!(!updates.view().notify);
        assert!(updates.view().button.is_some());
        updates.state = State::Available(stable("0.9.9").unwrap());
        assert!(updates.view().notify);
        updates.state = State::Failed("Offline".into());
        assert!(!updates.view().notify);
        updates.report_failure = true;
        assert!(updates.view().notify);
        assert_eq!(updates.view().button.unwrap().1, Action::Check);
    }
}
