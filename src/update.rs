//! Update check and self-update.
//!
//! A release is a `vX.Y.Z` tag on master. The check fetches master and the
//! tags into a private clone under the cache directory; installing checks the
//! tag out there and runs that version's own `install.sh --update`, which
//! builds and installs as the user, without sudo.
//!
//! The tray and the GUI each run a [`Poller`]; the install itself runs in a
//! separate `th-linux-lcd --update` process because it restarts the tray.
//! The daemon takes no part in this and has no network access.

use crate::{notify, shared};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::IsTerminal;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");
/// Time between automatic checks.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Wait after a failed check, or between automatic install attempts.
const RETRY_AFTER: Duration = Duration::from_secs(3600);
/// Automatic installs of one version stop after this many failures.
const MAX_AUTO_ATTEMPTS: u32 = 3;
const LOCK: &str = "th-lcd-update.lock";

// ── Versions ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Parses exactly `X.Y.Z`; pre-releases such as `1.0.0-rc1` are not versions.
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split('.').map(|p| {
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| p.parse().ok()).flatten()
        });
        let v = Version(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(v)
    }

    /// The version of this binary.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version(0, 0, 0))
    }
}

/// Formatted like the tag: `v1.2.3`.
impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "v{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Web page listing what changed between this version and `to`.
pub fn changes_url(to: Version) -> String {
    format!("{REPO_URL}/compare/{}...{to}", Version::current())
}

// ── Settings and state ────────────────────────────────────────────────────────

const PREFS_JSON: &str = "update.json";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Prefs {
    /// Look for new versions in the background and notify.
    pub check: bool,
    /// Install new versions without asking.
    pub auto_install: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { check: true, auto_install: false }
    }
}

pub fn load_prefs(data: &Path) -> Prefs {
    fs::read_to_string(data.join(PREFS_JSON)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_prefs(data: &Path, prefs: &Prefs) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
    shared::write_atomic(&data.join(PREFS_JSON), &json)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Failure {
    pub version: Version,
    pub attempts: u32,
    pub msg: String,
}

/// What the last check and install found. Written only while holding [`LOCK`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct State {
    /// Unix time of the last successful check.
    pub checked_at: u64,
    /// Newest version tagged on master.
    pub latest: Option<Version>,
    /// Version on disk; newer than a process that was running during an update.
    pub installed: Option<Version>,
    /// Version being installed and the PID doing it.
    pub installing: Option<(Version, u32)>,
    pub failure: Option<Failure>,
}

impl State {
    pub fn load() -> Self {
        fs::read_to_string(cache_dir().join("state.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        shared::write_atomic(&cache_dir().join("state.json"), &json)
    }

    fn on_disk(&self) -> Version {
        Version::current().max(self.installed.unwrap_or(Version(0, 0, 0)))
    }

    /// A version newer than the installed one, if the last check found any.
    pub fn available(&self) -> Option<Version> {
        self.latest.filter(|&v| v > self.on_disk())
    }

    /// Set when this process is older than the version on disk.
    pub fn restart_needed(&self) -> Option<Version> {
        self.installed.filter(|&v| v > Version::current())
    }

    /// The version being installed right now.
    pub fn installing(&self) -> Option<Version> {
        let (version, pid) = self.installing?;
        let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        cmdline.split(|&b| b == 0).any(|arg| arg == b"--update").then_some(version)
    }

    /// Why the available version could not be installed.
    pub fn failed(&self) -> Option<&Failure> {
        self.failure.as_ref().filter(|f| Some(f.version) == self.available())
    }

    fn check_due(&self, now: u64) -> bool {
        // A timestamp in the future means the clock was changed.
        now < self.checked_at || now - self.checked_at >= CHECK_EVERY.as_secs()
    }

    fn auto_install_ok(&self) -> bool {
        self.available().is_some()
            && self.installing().is_none()
            && self.failed().is_none_or(|f| f.attempts < MAX_AUTO_ATTEMPTS)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn cache_dir() -> PathBuf {
    let d = dirs::cache_dir().unwrap_or_else(shared::data_dir).join("th-linux-lcd").join("update");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn log_path() -> PathBuf {
    cache_dir().join("update.log")
}

/// Whether this copy was installed by `install.sh` (into `~/.local/bin`).
/// Distro packages belong to the package manager and need root to replace.
pub fn can_self_update() -> bool {
    dirs::home_dir().is_some_and(|h| shared::app_exe() == h.join(".local/bin/th-linux-lcd"))
}

// ── Check ─────────────────────────────────────────────────────────────────────

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        // Never run hooks from a user template, and give up on stalled transfers.
        .args(["-c", "core.hooksPath=/dev/null", "-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=30"])
        .args(args)
        .env("LC_ALL", "C")
        // The repository is public: fail instead of asking for a password.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "true")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "git is not installed; it is needed for updates".to_string(),
            _ => format!("git: {e}"),
        })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git: {}", err.trim().lines().last().unwrap_or("failed")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The `version` under `[package]` in a Cargo.toml.
fn manifest_version(toml: &str) -> Option<Version> {
    let package = toml.split("\n[").find(|s| s.trim_start_matches('[').starts_with("package]"))?;
    let line = package.lines().find(|l| l.split('=').next().is_some_and(|k| k.trim() == "version"))?;
    Version::parse(line.split('"').nth(1)?)
}

/// Fetch `url` into the clone at `repo` and return the newest release on master.
fn fetch_latest(repo: &Path, url: &str) -> Result<Option<Version>, String> {
    if !repo.join(".git").exists() {
        fs::create_dir_all(repo).map_err(|e| format!("cannot create {}: {e}", repo.display()))?;
        git(repo, &["init", "--quiet"])?;
    }
    git(
        repo,
        &[
            "fetch",
            "--quiet",
            "--prune",
            "--force",
            "--no-tags",
            url,
            "+refs/heads/master:refs/remotes/origin/master",
            "+refs/tags/*:refs/tags/*",
        ],
    )?;
    let tags = git(repo, &["tag", "--list", "v*", "--merged", "refs/remotes/origin/master"])?;
    let mut versions: Vec<Version> = tags.lines().filter_map(|t| Version::parse(t.trim().strip_prefix('v')?)).collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    for v in versions {
        // A tag whose Cargo.toml was not bumped would still report the old
        // version once installed, and be offered again forever.
        let manifest = git(repo, &["show", &format!("refs/tags/{v}:Cargo.toml")])?;
        if manifest_version(&manifest) == Some(v) {
            return Ok(Some(v));
        }
        eprintln!("[update] ignoring tag {v}: the version in its Cargo.toml is different");
    }
    Ok(None)
}

fn check_locked(state: &mut State) -> Result<(), String> {
    state.latest = fetch_latest(&cache_dir().join("src"), REPO_URL)?;
    state.checked_at = unix_now();
    state.save()
}

/// Look for a new version now.
pub fn check() -> Result<State, String> {
    let _lock = shared::lock_instance(LOCK)?.ok_or("another update check or install is running")?;
    let mut state = State::load();
    check_locked(&mut state)?;
    Ok(state)
}

/// Periodic work shared by the tray and the GUI. Call [`Poller::tick`] about
/// once a minute, off the UI thread.
#[derive(Default)]
pub struct Poller {
    last_check: Option<Instant>,
    last_install: Option<Instant>,
}

impl Poller {
    pub fn new() -> Self {
        // This process was just started from the installed binary, so its version
        // is the one on disk (also after a manual upgrade or downgrade).
        if let Ok(Some(_lock)) = shared::lock_instance(LOCK) {
            let mut state = State::load();
            if state.installed != Some(Version::current()) {
                state.installed = Some(Version::current());
                let _ = state.save();
            }
        }
        Self::default()
    }

    /// Check if it is time to, start an automatic install if wanted, and
    /// return the current state.
    pub fn tick(&mut self) -> State {
        let prefs = load_prefs(&shared::data_dir());
        let mut state = State::load();
        if !prefs.check {
            return state;
        }
        let waited = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() >= RETRY_AFTER);
        if state.check_due(unix_now()) && waited(self.last_check) {
            self.last_check = Some(Instant::now());
            match check() {
                Ok(s) => state = s,
                Err(e) => eprintln!("[update] {e}"),
            }
        }
        if prefs.auto_install && can_self_update() && state.auto_install_ok() && waited(self.last_install) {
            self.last_install = Some(Instant::now());
            if let Err(e) = start_install() {
                eprintln!("[update] {e}");
            }
        }
        state
    }
}

// ── Install ───────────────────────────────────────────────────────────────────

/// Start installing the newest version in a separate process.
pub fn start_install() -> Result<(), String> {
    let mut child: Child = Command::new(shared::app_exe())
        .arg("--update")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0) // outlives the tray, which the installer restarts
        .spawn()
        .map_err(|e| format!("cannot start the updater: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Last line of the installer log, without colours, as the error to show.
fn last_log_line(log: &str) -> String {
    let line = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("the installer failed");
    let mut text = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            text.push(c);
        }
    }
    text.trim().trim_start_matches("[✗]").trim().to_string()
}

fn install(version: Version) -> Result<(), String> {
    let src = cache_dir().join("src");
    git(&src, &["checkout", "--quiet", "--force", "--detach", &format!("refs/tags/{version}")])?;

    let mut cmd = Command::new("bash");
    cmd.args(["install.sh", "--update"]).current_dir(&src).stdin(Stdio::null());
    let interactive = std::io::stdout().is_terminal();
    if !interactive {
        let log = fs::File::create(log_path()).map_err(|e| format!("cannot write the update log: {e}"))?;
        cmd.stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log);
    }
    let status = cmd.status().map_err(|e| format!("cannot run the installer: {e}"))?;
    if status.success() {
        // Hundreds of MB, and the next version is rebuilt from scratch anyway.
        let _ = fs::remove_dir_all(src.join("target"));
        return Ok(());
    }
    Err(if interactive {
        "the installer failed; see the output above".into()
    } else {
        last_log_line(&String::from_utf8_lossy(&fs::read(log_path()).unwrap_or_default()))
    })
}

fn update() -> Result<String, String> {
    if !can_self_update() {
        return Err("this copy was not installed with install.sh; update it with your package manager".into());
    }
    // A check in the tray or GUI holds the lock for a moment; an install, for minutes.
    let mut tries = 0;
    let _lock = loop {
        match shared::lock_instance(LOCK)? {
            Some(lock) => break lock,
            None if tries < 150 && State::load().installing().is_none() => tries += 1,
            None => return Err("another update is already running".into()),
        }
        std::thread::sleep(Duration::from_millis(200));
    };

    let mut state = State::load();
    state.installed = Some(Version::current());
    check_locked(&mut state)?;
    let Some(version) = state.available() else {
        return Ok(format!("{} is the newest version", Version::current()));
    };

    eprintln!("[update] installing {version}");
    state.installing = Some((version, std::process::id()));
    state.save()?;
    let result = install(version);
    state.installing = None;
    match &result {
        Ok(()) => {
            state.installed = Some(version);
            state.failure = None;
        }
        Err(msg) => {
            let attempts = state.failure.as_ref().filter(|f| f.version == version).map_or(0, |f| f.attempts) + 1;
            state.failure = Some(Failure { version, attempts, msg: msg.clone() });
        }
    }
    state.save()?;

    if !std::io::stdout().is_terminal() {
        let (title, body) = match &result {
            Ok(()) => (format!("Updated to {version}"), "Restart the app window if it is open.".to_string()),
            Err(msg) => (format!("Could not install {version}"), format!("{msg}\nLog: {}", log_path().display())),
        };
        if let Err(e) = notify::send(&title, &body, &[]) {
            eprintln!("[update] {e}");
        }
    }
    result.map(|()| format!("updated to {version}"))
}

/// `th-linux-lcd --update`; returns the process exit code.
pub fn run_update() -> i32 {
    match update() {
        Ok(msg) => {
            println!("th-linux-lcd: {msg}");
            0
        }
        Err(e) => {
            eprintln!("th-linux-lcd: {e}");
            1
        }
    }
}

// ── Notification ──────────────────────────────────────────────────────────────

/// Version the user was last notified about, so each is announced once.
fn notified_path() -> PathBuf {
    cache_dir().join("notified")
}

/// Announce `state.available()` once. The notification offers to install it;
/// clicking it runs `open_app`.
pub fn notify_available(state: &State, open_app: impl FnOnce() + Send + 'static) {
    let prefs = load_prefs(&shared::data_dir());
    let Some(version) = state.available() else { return };
    let can_install = can_self_update();
    // Automatic installs announce their result instead.
    if !prefs.check || (prefs.auto_install && can_install) || state.installing().is_some() {
        return;
    }
    if fs::read_to_string(notified_path()).is_ok_and(|s| s == version.to_string()) {
        return;
    }
    if let Err(e) = shared::write_atomic(&notified_path(), version.to_string().as_bytes()) {
        // Without the record this would repeat every minute.
        return eprintln!("[update] {e}");
    }
    std::thread::spawn(move || {
        let title = format!("TH Linux LCD {version} is available");
        let body = format!("You have {}.", Version::current());
        let mut actions = vec![("default", "Open"), ("changes", "What's new")];
        if can_install {
            actions.insert(1, ("install", "Update now"));
        }
        match notify::send(&title, &body, &actions) {
            Ok(Some(key)) if key == "install" => {
                if let Err(e) = start_install() {
                    eprintln!("[update] {e}");
                }
            }
            Ok(Some(key)) if key == "changes" => open_url(&changes_url(version)),
            Ok(Some(_)) => open_app(),
            Ok(None) => {}
            Err(e) => {
                eprintln!("[update] {e}");
                // Nobody saw it; try again at the next poll.
                let _ = fs::remove_file(notified_path());
            }
        }
    });
}

pub fn open_url(url: &str) {
    match Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).process_group(0).spawn() {
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => eprintln!("[update] cannot open {url}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_order() {
        assert_eq!(Version::parse("1.2.3"), Some(Version(1, 2, 3)));
        for bad in ["", "1.2", "1.2.3.4", "1.2.3-rc1", "1.+2.3", "1..3", "v1.2.3", "1.2.99999999999"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert_eq!(manifest_version(include_str!("../Cargo.toml")), Some(Version::current()));
        assert_eq!(manifest_version("[dependencies]\nversion = \"9.9.9\"\n"), None);
    }

    #[test]
    fn state_decides_what_to_offer() {
        let Version(a, b, c) = Version::current();
        let next = Version(a, b, c + 1);
        let mut s = State { latest: Some(Version::current()), ..Default::default() };
        assert_eq!(s.available(), None);
        s.latest = Some(next);
        assert_eq!(s.available(), Some(next));
        assert!(s.auto_install_ok());
        s.failure = Some(Failure { version: next, attempts: MAX_AUTO_ATTEMPTS, msg: String::new() });
        assert!(!s.auto_install_ok());
        // A failure of an older version does not block the next one.
        s.latest = Some(Version(a, b, c + 2));
        assert!(s.auto_install_ok());
        // After an install the old process asks for a restart, not another update.
        s.installed = s.latest;
        assert_eq!((s.available(), s.restart_needed()), (None, s.latest));
        // A PID that is not an updater does not count as installing.
        s.installing = Some((next, std::process::id()));
        assert_eq!(s.installing(), None);

        s.checked_at = 1_000_000;
        assert!(!s.check_due(1_000_060));
        assert!(s.check_due(1_000_000 + CHECK_EVERY.as_secs()));
        assert!(s.check_due(5));
    }

    #[test]
    fn log_line_is_cleaned() {
        assert_eq!(last_log_line("a\n\x1b[0;31m[✗]\x1b[0m needs sudo\n\n"), "needs sudo");
        assert_eq!(last_log_line(""), "the installer failed");
    }

    #[test]
    fn only_matching_tags_on_master_count() {
        let tmp = std::env::temp_dir().join(format!("th-lcd-update-{}", uuid::Uuid::new_v4()));
        let (origin, clone) = (tmp.join("origin"), tmp.join("clone"));
        fs::create_dir_all(&origin).unwrap();
        let run = |args: &[&str]| {
            let id =
                ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"];
            git(&origin, &[&id[..], args].concat()).unwrap()
        };
        let commit = |version: &str| {
            fs::write(origin.join("Cargo.toml"), format!("[package]\nname = \"x\"\nversion = \"{version}\"\n"))
                .unwrap();
            run(&["add", "."]);
            run(&["commit", "--quiet", "--allow-empty", "-m", version]);
        };
        let latest = || fetch_latest(&clone, origin.to_str().unwrap()).unwrap();

        run(&["init", "--quiet", "-b", "master"]);
        commit("0.9.0");
        assert_eq!(latest(), None);
        run(&["tag", "v0.9.0"]);
        commit("0.10.0");
        run(&["tag", "-a", "v0.10.0", "-m", "annotated"]);
        run(&["tag", "v0.11.0-rc1"]);
        assert_eq!(latest(), Some(Version(0, 10, 0)));

        // Tagged on another branch: not a release until it is merged.
        run(&["checkout", "--quiet", "-b", "dev"]);
        commit("0.12.0");
        run(&["tag", "v0.12.0"]);
        assert_eq!(latest(), Some(Version(0, 10, 0)));
        run(&["checkout", "--quiet", "master"]);
        run(&["merge", "--quiet", "--ff-only", "dev"]);
        assert_eq!(latest(), Some(Version(0, 12, 0)));

        // Cargo.toml not bumped.
        run(&["tag", "v0.13.0"]);
        assert_eq!(latest(), Some(Version(0, 12, 0)));
        // A withdrawn tag is no longer offered.
        run(&["tag", "-d", "v0.12.0"]);
        assert_eq!(latest(), Some(Version(0, 10, 0)));
        fs::remove_dir_all(&tmp).unwrap();
    }
}
