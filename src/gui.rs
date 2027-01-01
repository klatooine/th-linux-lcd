//! The app window: state, and everything the screens can do. What they look
//! like is in `gui/screens.rs`, colours and widgets are in `gui/theme.rs`.

mod screens;
mod theme;

use eframe::egui;
use egui::{TextureHandle, TextureOptions};
use image::RgbImage;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use th_linux_lcd::backup::{self, Exported, Restored};
use th_linux_lcd::import::{self, Control, Fit};
use th_linux_lcd::library::{self, Item, Library, Parts, Rendition};
use th_linux_lcd::overlay::{self, Layer};
use th_linux_lcd::shared::{
    self, daemon_cmd, decode_thumbnail, frame_file, frames_dir, socket_path, Cmd, DaemonStatus, OnDevice,
    OverlaySettings, OverlayStyle, Resp, Video,
};
use th_linux_lcd::update;

const STATUS_POLL: Duration = Duration::from_secs(1);
/// How long a message stays, and how long a removal can be undone.
const TOAST_TIME: Duration = Duration::from_secs(6);

// ── State ─────────────────────────────────────────────────────────────────────

/// The three things the cooler can show.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Slot {
    Live,
    Idle,
    Startup,
}

impl Slot {
    const ALL: [Slot; 3] = [Slot::Live, Slot::Idle, Slot::Startup];

    fn name(self) -> &'static str {
        match self {
            Slot::Live => "Live",
            Slot::Idle => "Idle",
            Slot::Startup => "Startup",
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Main,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
enum Panel {
    Library,
    Stats,
}

/// Result of work done off the UI thread. `Ok(None)` means the user cancelled.
#[allow(clippy::large_enum_variant)] // one at a time, moved once
enum BgDone {
    Peeked(Result<Option<(PathBuf, RgbImage)>, String>),
    Added(Result<Parts, String>),
    Defaults(Result<Vec<Parts>, String>),
    VideoMade(String, Result<Video, String>),
    /// A rendition made on the way is kept even when sending it failed.
    Uploaded {
        slot: Slot,
        item: String,
        made: Option<Rendition>,
        result: Result<(), String>,
    },
    BackupExported(Result<Option<(PathBuf, Exported)>, String>),
    BackupPicked(Result<Option<(PathBuf, usize)>, String>),
    BackupImported(Result<Restored, String>, bool),
}

struct BgTask {
    rx: Receiver<BgDone>,
    label: String,
    /// Writing to the cooler's memory, for this slot.
    writing: Option<Slot>,
    /// Progress and cancelling, for imports only.
    import: Option<Arc<Control>>,
}

/// Results of daemon commands and of starting the daemon, sent to the UI thread.
enum Event {
    /// A quick command finished.
    Sent(Result<(), String>),
    DaemonStarted(Result<(), String>, Option<Child>),
}

/// Runs quick daemon commands in order on their own thread, so a busy daemon
/// (e.g. during an upload) never freezes the window.
fn start_cmd_worker(events: Sender<Event>, ctx: egui::Context) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::spawn(move || {
        for cmd in rx {
            if events.send(Event::Sent(run_cmd(&cmd))).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    tx
}

/// Send a command that is answered with `Ok` and wait for the answer.
fn run_cmd(cmd: &Cmd) -> Result<(), String> {
    match daemon_cmd(cmd)? {
        Resp::Ok => Ok(()),
        Resp::Err { msg } => Err(msg),
        Resp::Status(_) => Err("unexpected reply from the background service".into()),
    }
}

struct Toast {
    text: String,
    error: bool,
    since: Instant,
}

/// The "Add" dialog.
struct AddDialog {
    path: PathBuf,
    name: String,
    image: RgbImage,
    whole: bool,
    /// Where to crop along the longer side, 0..=1.
    at: f32,
    /// Preview and the settings it was made with.
    preview: Option<(TextureHandle, Fit)>,
}

impl AddDialog {
    fn fit(&self) -> Fit {
        if self.whole {
            return Fit::Whole;
        }
        let (w, h) = self.image.dimensions();
        Fit::Fill { x: if w > h { self.at } else { 0.5 }, y: if h > w { self.at } else { 0.5 } }
    }
}

/// A backup picked for import, waiting for the user's choice.
struct PickedBackup {
    path: PathBuf,
    items: usize,
    replace: bool,
}

/// A removal that can still be undone.
struct Removed {
    index: usize,
    parts: Parts,
    was_playing: bool,
    since: Instant,
}

/// What the Settings screen shows about updates.
struct Updates {
    prefs: update::Prefs,
    state: update::State,
    last_reload: Instant,
    /// A "check now" in progress.
    checking: Option<Receiver<Result<update::State, String>>>,
    /// Result of the last "check now" or install click.
    message: String,
}

impl Updates {
    fn new(data: &Path) -> Self {
        Self {
            prefs: update::load_prefs(data),
            state: update::State::load(),
            last_reload: Instant::now(),
            checking: None,
            message: String::new(),
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Ok(result) => {
                    self.checking = None;
                    self.message = match result {
                        Ok(state) => {
                            self.state = state;
                            match self.state.available() {
                                Some(_) => String::new(),
                                None => "You have the newest version.".into(),
                            }
                        }
                        Err(e) => format!("Error: {e}"),
                    };
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.checking = None,
            }
        }
        if self.last_reload.elapsed() >= STATUS_POLL {
            self.last_reload = Instant::now();
            self.state = update::State::load();
        }
    }

    fn check_now(&mut self) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::check());
        });
        self.message.clear();
        self.checking = Some(rx);
    }

    fn install(&mut self) {
        self.message = match update::start_install() {
            Ok(()) => String::new(),
            Err(e) => format!("Error: {e}"),
        };
    }
}

pub struct App {
    data_dir: PathBuf,
    lib: Library,
    on_device: OnDevice,
    /// Global settings (screen rotation).
    settings: shared::Settings,
    page: Page,
    slot: Slot,
    panel: Panel,
    /// Selected item per slot.
    selected: [Option<String>; 3],
    /// Scroll to the selected item, which was just added.
    reveal: bool,
    /// Asking before writing the selected item to the cooler.
    confirm_write: bool,
    add: Option<AddDialog>,
    picked_backup: Option<PickedBackup>,
    backup_note: String,
    removed: Option<Removed>,
    toast: Option<Toast>,
    daemon_status: DaemonStatus,
    daemon_connected: bool,
    daemon_child: Option<Child>,
    starting_daemon: bool,
    events: (Sender<Event>, Receiver<Event>),
    cmd_queue: Sender<Cmd>,
    /// Commands queued or running.
    cmds_pending: usize,
    ctx: egui::Context,
    last_status_poll: Option<Instant>,
    bg_task: Option<BgTask>,
    preview_texture: Option<TextureHandle>,
    preview_frame_idx: usize,
    last_frame_time: Instant,
    thumb_cache: HashMap<String, TextureHandle>,
    style_samples: Vec<TextureHandle>,
    instance: GuiInstance,
    /// Overlay layer for the live preview, keyed by its text.
    preview_layer: (String, Option<Layer>),
    /// Overlay settings being edited but not yet confirmed by the daemon
    /// (e.g. while a slider is dragged), and when they last changed.
    overlay_edit: Option<(OverlaySettings, Instant)>,
    updates: Updates,
}

// ── Work done off the UI thread ───────────────────────────────────────────────

fn daemon_reachable() -> bool {
    UnixStream::connect(socket_path()).is_ok()
}

fn file_stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().to_string()
}

/// Run a zenity file picker. `Ok(None)` if the user cancelled.
fn pick_file(title: &str, filter: &str) -> Result<Option<PathBuf>, String> {
    zenity_file(&[&format!("--title={title}"), &format!("--file-filter={filter}")])
}

fn zenity_file(args: &[&str]) -> Result<Option<PathBuf>, String> {
    let out =
        Command::new("zenity").arg("--file-selection").args(args).stdin(Stdio::null()).output().map_err(|e| match e
            .kind()
        {
            std::io::ErrorKind::NotFound => "zenity is not installed; it is needed for the file picker".to_string(),
            _ => format!("zenity: {e}"),
        })?;
    if !out.status.success() {
        return Ok(None);
    }
    let mut bytes = out.stdout;
    while bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok((!bytes.is_empty()).then(|| PathBuf::from(OsString::from_vec(bytes))))
}

fn pick_source() -> Result<Option<PathBuf>, String> {
    let ext = ["gif", "png", "jpg", "jpeg", "webp"];
    let all: Vec<String> = ext.iter().flat_map(|e| [format!("*.{e}"), format!("*.{}", e.to_uppercase())]).collect();
    pick_file("Add a GIF or picture", &format!("GIFs and pictures | {}", all.join(" ")))
}

fn peek_task(path: Option<PathBuf>) -> Result<Option<(PathBuf, RgbImage)>, String> {
    let path = match path {
        Some(p) => p,
        None => match pick_source()? {
            Some(p) => p,
            None => return Ok(None),
        },
    };
    library::check_size(&path)?;
    let (image, _) = import::peek(&path)?;
    Ok(Some((path, image)))
}

/// Start the daemon and wait until it answers. Returns the child process if it
/// was started directly rather than through systemd.
fn start_daemon() -> (Result<(), String>, Option<Child>) {
    // Prefer the systemd user service when it is installed.
    let via_systemd = Command::new("systemctl")
        .args(["--user", "start", "th-linux-lcd.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let mut child = None;
    if !via_systemd {
        // Own process group, so Ctrl-C in the GUI's terminal does not kill it.
        match Command::new(shared::app_exe()).arg("--daemon").stdin(Stdio::null()).process_group(0).spawn() {
            Ok(c) => child = Some(c),
            Err(e) => return (Err(format!("it could not start: {e}")), None),
        }
    }
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if daemon_reachable() {
            return (Ok(()), child);
        }
    }
    (Err("it did not start. Run `th-linux-lcd --daemon` in a terminal to see why".into()), child)
}

/// Ask where to save and write a backup there.
fn export_backup_task(data: &Path) -> Result<Option<(PathBuf, Exported)>, String> {
    let date = Command::new("date").arg("+%Y-%m-%d").output().ok().filter(|o| o.status.success());
    let date = date.map(|o| format!("-{}", String::from_utf8_lossy(&o.stdout).trim())).unwrap_or_default();
    let suggested = dirs::home_dir().unwrap_or_default().join(format!("th-linux-lcd-backup{date}.tar"));
    let picked = zenity_file(&[
        "--save",
        "--confirm-overwrite",
        "--title=Export Backup",
        "--file-filter=Backup | *.tar",
        &format!("--filename={}", suggested.display()),
    ])?;
    let Some(mut dest) = picked else { return Ok(None) };
    if !dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("tar")) {
        dest.as_mut_os_string().push(".tar");
        // The picker only asked about overwriting the name without ".tar".
        if dest.exists() {
            return Err(format!("{} already exists; choose another name", dest.display()));
        }
    }
    let done = backup::export(data, &dest)?;
    Ok(Some((dest, done)))
}

/// "1 item" / "3 items"
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// The square preview of `img` as the importer would fit it.
fn fitted(img: &RgbImage, fit: Fit, size: u32) -> RgbImage {
    use image::imageops::{crop_imm, overlay, resize, FilterType::Triangle};
    let (w, h) = img.dimensions();
    match fit {
        Fit::Stretch => resize(img, size, size, Triangle),
        Fit::Whole => {
            let scale = size as f32 / w.max(h) as f32;
            let side = |v: u32| ((v as f32 * scale).round() as u32).clamp(1, size);
            let small = resize(img, side(w), side(h), Triangle);
            let mut out = RgbImage::new(size, size);
            let (dx, dy) = ((size - small.width()) / 2, (size - small.height()) / 2);
            overlay(&mut out, &small, dx.into(), dy.into());
            out
        }
        Fit::Fill { x, y } => {
            let s = w.min(h);
            let (cx, cy) = (((w - s) as f32 * x).round() as u32, ((h - s) as f32 * y).round() as u32);
            resize(&*crop_imm(img, cx, cy, s, s), size, size, Triangle)
        }
    }
}

// ── Single instance ───────────────────────────────────────────────────────────

/// Single-instance guard for the GUI. A second launch (from the tray or the
/// app menu) asks the running window to come forward and then exits.
struct GuiInstance {
    _lock: Option<std::fs::File>,
    show_requested: Arc<AtomicBool>,
    ctx: Arc<OnceLock<egui::Context>>,
    socket: Option<PathBuf>,
}

fn request_show(sock: &Path) -> bool {
    UnixStream::connect(sock).and_then(|mut s| s.write_all(b"show\n")).is_ok()
}

impl GuiInstance {
    /// Returns `None` if another GUI is running (it has been asked to show itself).
    fn acquire() -> Option<Self> {
        let sock = shared::gui_socket_path();
        for _ in 0..20 {
            if request_show(&sock) {
                return None;
            }
            match shared::lock_instance(shared::GUI_LOCK) {
                Ok(Some(lock)) => return Some(Self::listen(Some(lock), sock)),
                Ok(None) => std::thread::sleep(Duration::from_millis(100)), // another GUI is starting
                Err(e) => {
                    eprintln!("[gui] {e}; running without single-instance support");
                    return Some(Self::listen(None, sock));
                }
            }
        }
        None
    }

    fn listen(lock: Option<std::fs::File>, sock: PathBuf) -> Self {
        let show_requested = Arc::new(AtomicBool::new(false));
        let ctx: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
        let mut socket = None;
        if lock.is_some() {
            // We hold the lock, so any existing socket is stale.
            let _ = std::fs::remove_file(&sock);
            match UnixListener::bind(&sock) {
                Ok(listener) => {
                    let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
                    let (flag, ctx) = (Arc::clone(&show_requested), Arc::clone(&ctx));
                    std::thread::spawn(move || {
                        for mut conn in listener.incoming().flatten() {
                            let mut buf = [0u8; 16];
                            let _ = conn.set_read_timeout(Some(Duration::from_secs(1)));
                            if conn.read(&mut buf).is_ok_and(|n| buf[..n].starts_with(b"show")) {
                                flag.store(true, Ordering::Relaxed);
                                if let Some(ctx) = ctx.get() {
                                    ctx.request_repaint();
                                }
                            }
                        }
                    });
                    socket = Some(sock);
                }
                Err(e) => eprintln!("[gui] cannot bind {}: {e}", sock.display()),
            }
        }
        Self { _lock: lock, show_requested, ctx, socket }
    }
}

impl Drop for GuiInstance {
    fn drop(&mut self) {
        if let Some(sock) = &self.socket {
            let _ = std::fs::remove_file(sock);
        }
    }
}

// ── App: state & actions ──────────────────────────────────────────────────────

impl App {
    fn new(cc: &eframe::CreationContext, instance: GuiInstance) -> Self {
        theme::setup(&cc.egui_ctx);
        let _ = instance.ctx.set(cc.egui_ctx.clone());
        let data = shared::data_dir();
        let (lib, warnings) = Library::load(&data);

        let events = channel();
        let mut app = App {
            on_device: shared::load_on_device(&data),
            settings: shared::load_settings(&data),
            updates: Updates::new(&data),
            page: Page::Main,
            slot: Slot::Live,
            panel: Panel::Library,
            selected: Default::default(),
            reveal: false,
            confirm_write: false,
            add: None,
            picked_backup: None,
            backup_note: String::new(),
            removed: None,
            toast: None,
            daemon_status: DaemonStatus::default(),
            daemon_connected: false,
            daemon_child: None,
            starting_daemon: false,
            cmd_queue: start_cmd_worker(events.0.clone(), cc.egui_ctx.clone()),
            events,
            cmds_pending: 0,
            ctx: cc.egui_ctx.clone(),
            last_status_poll: None,
            bg_task: None,
            preview_texture: None,
            preview_frame_idx: 0,
            last_frame_time: Instant::now(),
            thumb_cache: HashMap::new(),
            style_samples: Vec::new(),
            instance,
            preview_layer: (String::new(), None),
            overlay_edit: None,
            data_dir: data,
            lib,
        };

        // Rotation is applied by the daemon; drop old pre-rotated frame caches.
        for v in &app.lib.videos {
            if shared::is_valid_id(&v.id) {
                let _ = std::fs::remove_dir_all(shared::rotated_frames_dir(&app.data_dir, &v.id));
            }
        }
        app.ensure_daemon();
        app.poll_status();
        for slot in Slot::ALL {
            let current = app.current(slot).or(app.lib.items.first()).map(|it| it.id.clone());
            app.selected[slot as usize] = current;
        }
        // The tray does this too, but it may not be running.
        std::thread::spawn(|| {
            let mut poller = update::Poller::new();
            loop {
                poller.tick();
                std::thread::sleep(Duration::from_secs(60));
            }
        });
        if warnings.is_empty() {
            app.add_defaults();
        } else {
            app.error(warnings.join("; "));
        }
        app
    }

    /// Start the background service, without waiting for it, if it is not running.
    fn ensure_daemon(&mut self) {
        if self.starting_daemon || daemon_reachable() {
            return;
        }
        self.starting_daemon = true;
        let (events, ctx) = (self.events.0.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let (result, child) = start_daemon();
            let _ = events.send(Event::DaemonStarted(result, child));
            ctx.request_repaint();
        });
    }

    fn say(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), error: false, since: Instant::now() });
    }

    /// Errors stay until they are closed.
    fn error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), error: true, since: Instant::now() });
    }

    fn save_library(&mut self) {
        if let Err(e) = self.lib.save(&self.data_dir) {
            self.error(format!("The library could not be saved: {e}"));
        }
    }

    /// The item the cooler is showing (live) or has stored (idle, startup), as
    /// far as the app knows.
    fn current(&self, slot: Slot) -> Option<&Item> {
        let id = match slot {
            Slot::Live => self.daemon_status.playing_id.as_ref().filter(|_| self.daemon_status.streaming),
            Slot::Idle => self.on_device.standby.as_ref(),
            Slot::Startup => self.on_device.boot.as_ref(),
        };
        self.lib.by_rendition(id?)
    }

    fn selected_item(&self) -> Option<&Item> {
        self.lib.get(self.selected[self.slot as usize].as_ref()?)
    }

    fn select(&mut self, id: String) {
        let slot = &mut self.selected[self.slot as usize];
        if slot.as_ref() != Some(&id) {
            *slot = Some(id);
            self.reset_preview();
        }
        self.confirm_write = false;
    }

    fn switch_slot(&mut self, slot: Slot) {
        self.page = Page::Main;
        if self.slot != slot {
            self.slot = slot;
            self.panel = Panel::Library;
            self.confirm_write = false;
            self.reset_preview();
        }
    }

    // ── Pictures ──────────────────────────────────────────────────────────

    fn reset_preview(&mut self) {
        self.preview_texture = None;
        self.preview_frame_idx = 0;
    }

    fn thumb(&mut self, ctx: &egui::Context, id: &str) -> Option<egui::TextureId> {
        if !self.thumb_cache.contains_key(id) {
            let (pixels, size) = decode_thumbnail(self.lib.thumbnail(self.lib.get(id)?))?;
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
            self.thumb_cache.insert(id.to_string(), ctx.load_texture(id, image, TextureOptions::LINEAR));
        }
        self.thumb_cache.get(id).map(|t| t.id())
    }

    /// The stats overlay as the daemon would draw it right now (None when off).
    fn current_overlay(&mut self) -> Option<&Layer> {
        let settings = self.overlay_settings();
        if !settings.enabled {
            return None;
        }
        let rows = overlay::rows(&self.daemon_status.metrics, &settings);
        let key = overlay::key(&rows, &settings);
        if key != self.preview_layer.0 {
            self.preview_layer = (key, Layer::render(&rows, &settings));
        }
        self.preview_layer.1.as_ref()
    }

    /// Overlay settings to show: a pending edit if any, else what the daemon reports.
    fn overlay_settings(&self) -> OverlaySettings {
        self.overlay_edit.map_or(self.daemon_status.overlay, |(s, _)| s)
    }

    /// Change the overlay: in the preview at once, on the LCD when `commit`.
    fn edit_overlay(&mut self, next: OverlaySettings, commit: bool) {
        self.overlay_edit = Some((next, Instant::now()));
        self.preview_texture = None;
        if commit {
            self.send(Cmd::SetOverlay { settings: next });
        }
    }

    /// One sample per overlay style, drawn by the real overlay code.
    fn style_samples(&mut self, ctx: &egui::Context) -> Vec<(egui::TextureId, egui::Vec2)> {
        if self.style_samples.is_empty() {
            let metrics = shared::Metrics { cpu_temp: Some(46.0), ..Default::default() };
            for style in OverlayStyle::ALL {
                let settings =
                    OverlaySettings { enabled: true, style, size: 1.0, vertical: 0.5, ..OverlaySettings::default() };
                let [r, g, b, _] = theme::RAISED.to_array();
                let mut canvas =
                    image::RgbaImage::from_pixel(shared::LCD_SIZE, shared::LCD_SIZE, image::Rgba([r, g, b, 255]));
                if let Some(layer) = Layer::render(&overlay::rows(&metrics, &settings), &settings) {
                    layer.apply(&mut canvas, 4);
                }
                let (w, h) = (150, 76);
                let at = |side: u32| (shared::LCD_SIZE - side) / 2;
                let part = image::imageops::crop_imm(&canvas, at(w), at(h), w, h).to_image();
                let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &part);
                self.style_samples.push(ctx.load_texture(style.name(), image, TextureOptions::LINEAR));
            }
        }
        self.style_samples.iter().map(|t| (t.id(), t.resolution_vec2())).collect()
    }

    fn set_preview(&mut self, ctx: &egui::Context, bytes: &[u8]) {
        let Ok(img) = image::load_from_memory(bytes) else { return };
        let mut rgba = img.to_rgba8();
        // Live is shown exactly as on the LCD: with the stats.
        if self.slot == Slot::Live && rgba.dimensions() == (shared::LCD_SIZE, shared::LCD_SIZE) {
            if let Some(layer) = self.current_overlay() {
                layer.apply(&mut rgba, 4);
            }
        }
        let size = [rgba.width() as usize, rgba.height() as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
        self.preview_texture = Some(ctx.load_texture("preview", image, TextureOptions::LINEAR));
    }

    /// Advance the large preview. Idle is a still picture, the others move.
    fn tick_preview(&mut self, ctx: &egui::Context) {
        let Some(item) = self.selected_item() else {
            self.preview_texture = None;
            return;
        };
        let video = self.lib.video(item).filter(|v| v.frame_count > 0).cloned();
        let still = self.lib.standby(item).map(|s| PathBuf::from(&s.path));
        let thumb = self.lib.thumbnail(item).to_string();
        match (video, still) {
            (video, Some(path)) if self.slot == Slot::Idle || video.is_none() => {
                if self.preview_texture.is_none() {
                    if let Ok(bytes) = std::fs::read(path) {
                        self.set_preview(ctx, &bytes);
                    }
                }
            }
            (Some(v), _) => {
                let moving = self.slot != Slot::Idle && v.frame_count > 1;
                let frame_time = Duration::from_secs_f32(1.0 / v.fps.max(1.0));
                let due = moving && self.last_frame_time.elapsed() >= frame_time;
                if due {
                    self.preview_frame_idx = (self.preview_frame_idx + 1) % v.frame_count;
                    self.last_frame_time = Instant::now();
                }
                if due || self.preview_texture.is_none() {
                    let path =
                        frame_file(&frames_dir(&self.data_dir, &v.id), self.preview_frame_idx % v.frame_count + 1);
                    if let Ok(bytes) = std::fs::read(path) {
                        self.set_preview(ctx, &bytes);
                    }
                }
                if moving {
                    ctx.request_repaint_after(frame_time);
                }
            }
            // A startup animation from an older version, without its GIF.
            _ => {
                if self.preview_texture.is_none() {
                    if let Some((pixels, size)) = decode_thumbnail(&thumb) {
                        let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
                        self.preview_texture = Some(ctx.load_texture("preview", image, TextureOptions::LINEAR));
                    }
                }
            }
        }
    }

    // ── Background service ────────────────────────────────────────────────

    fn poll_status(&mut self) {
        if self.last_status_poll.is_some_and(|t| t.elapsed() < STATUS_POLL) {
            return;
        }
        self.last_status_poll = Some(Instant::now());
        // Reap a daemon we spawned if it has exited.
        if let Some(child) = &mut self.daemon_child {
            if !matches!(child.try_wait(), Ok(None)) {
                self.daemon_child = None;
            }
        }
        if let Ok(Resp::Status(s)) = daemon_cmd(&Cmd::Status) {
            // Drop a pending overlay edit once the daemon has it (or it went stale).
            if let Some((edit, at)) = self.overlay_edit {
                if edit == s.overlay || (self.cmds_pending == 0 && at.elapsed() > Duration::from_secs(3)) {
                    self.overlay_edit = None;
                }
            }
            self.daemon_status = s;
            self.daemon_connected = true;
        } else {
            self.daemon_status = DaemonStatus::default();
            self.daemon_connected = false;
        }
    }

    /// The cooler is there and can be talked to.
    fn ready(&self) -> bool {
        self.daemon_connected && self.daemon_status.device_found
    }

    /// Something is being written to the cooler's memory.
    fn writing(&self) -> bool {
        self.daemon_status.flash_busy || self.bg_task.as_ref().is_some_and(|t| t.writing.is_some())
    }

    /// Queue a quick command. If it fails, the error is shown.
    fn send(&mut self, cmd: Cmd) {
        if self.cmd_queue.send(cmd).is_ok() {
            self.cmds_pending += 1;
        } else {
            self.error("Something went wrong in the background. Restart the app.");
        }
    }

    fn poll_events(&mut self) {
        while let Ok(event) = self.events.1.try_recv() {
            self.last_status_poll = None;
            match event {
                Event::Sent(result) => {
                    self.cmds_pending = self.cmds_pending.saturating_sub(1);
                    if let Err(e) = result {
                        self.error(e);
                        // Show what the cooler really has.
                        self.overlay_edit = None;
                        self.preview_texture = None;
                    }
                }
                Event::DaemonStarted(result, child) => {
                    self.starting_daemon = false;
                    if child.is_some() {
                        self.daemon_child = child;
                    }
                    if let Err(e) = result {
                        self.error(format!("The background service is not running: {e}"));
                    }
                }
            }
        }
    }

    fn play_cmd(&self, v: &Video) -> Cmd {
        Cmd::Play {
            frames_dir: frames_dir(&self.data_dir, &v.id).display().to_string(),
            fps: v.fps,
            frame_count: v.frame_count,
            id: v.id.clone(),
            rotation: self.settings.rotation,
        }
    }

    fn play_selected(&mut self) {
        let Some(item) = self.selected_item() else { return };
        if let Some(v) = self.lib.video(item) {
            self.send(self.play_cmd(v));
            return;
        }
        // An item from an older version that was never streamed.
        let Some(parts) = self.lib.parts(&item.id.clone()) else { return };
        let data = self.data_dir.clone();
        self.spawn_import("Getting it ready…", move |ctl| {
            BgDone::VideoMade(parts.item.id.clone(), parts.make_video(&data, ctl))
        });
    }

    fn set_screen(&mut self, on: bool) {
        self.send(if on { Cmd::ScreenOn } else { Cmd::ScreenOff });
    }

    /// Change the global screen rotation (how the cooler is mounted). It applies
    /// to everything sent to the LCD; a running stream is re-sent at once.
    fn set_rotation(&mut self, rotation: i32) {
        self.settings.rotation = shared::normalize_rotation(rotation);
        if let Err(e) = shared::save_settings(&self.data_dir, &self.settings) {
            self.error(format!("The rotation could not be saved: {e}"));
            return;
        }
        self.replay();
    }

    /// Send what is playing again, at the current rotation.
    fn replay(&mut self) {
        let playing = self.current(Slot::Live).and_then(|it| self.lib.video(it)).map(|v| self.play_cmd(v));
        if let Some(cmd) = playing {
            self.send(cmd);
        }
    }

    // ── Background work ───────────────────────────────────────────────────

    fn spawn_bg(
        &mut self,
        label: impl Into<String>,
        writing: Option<Slot>,
        work: impl FnOnce() -> BgDone + Send + 'static,
    ) {
        if self.bg_task.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.bg_task = Some(BgTask { rx, label: label.into(), writing, import: None });
    }

    /// Like `spawn_bg`, for an import that reports progress and can be cancelled.
    fn spawn_import(&mut self, label: impl Into<String>, work: impl FnOnce(&Control) -> BgDone + Send + 'static) {
        let ctl = Arc::new(Control::default());
        let worker = Arc::clone(&ctl);
        self.spawn_bg(label, None, move || work(&worker));
        if let Some(task) = &mut self.bg_task {
            task.import = Some(ctl);
        }
    }

    fn poll_bg(&mut self) {
        let Some(task) = &self.bg_task else { return };
        match task.rx.try_recv() {
            Ok(done) => {
                self.bg_task = None;
                self.finish_bg(done);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.bg_task = None;
                self.error("Something went wrong in the background. Try again.");
            }
        }
    }

    fn start_add(&mut self, path: Option<PathBuf>) {
        self.spawn_bg("Opening…", None, move || BgDone::Peeked(peek_task(path)));
    }

    fn finish_add(&mut self) {
        let Some(d) = self.add.take() else { return };
        let (data, fit) = (self.data_dir.clone(), d.fit());
        let name = match d.name.trim() {
            "" => file_stem(&d.path),
            name => name.to_string(),
        };
        let label = format!("Adding {name}…");
        self.spawn_import(label, move |ctl| BgDone::Added(library::add(&data, &d.path, &name, fit, ctl)));
    }

    /// Put the built-in animations in the library, the first time only.
    fn add_defaults(&mut self) {
        if library::has_defaults(&self.data_dir) {
            return;
        }
        let data = self.data_dir.clone();
        let have: Vec<String> = self.lib.items.iter().map(|it| it.id.clone()).collect();
        self.spawn_bg("Adding the built-in animations…", None, move || {
            BgDone::Defaults(library::add_defaults(&data, &have))
        });
    }

    /// Write the selected item to the cooler's memory. What is sent is made
    /// first, at the current screen rotation.
    fn start_write(&mut self) {
        self.confirm_write = false;
        let slot = self.slot;
        let Some(parts) = self.selected_item().and_then(|it| self.lib.parts(&it.id)) else { return };
        let (data, rotation) = (self.data_dir.clone(), self.settings.rotation);
        self.spawn_bg("Saving to the cooler…", Some(slot), move || {
            let made = match slot {
                Slot::Startup => parts
                    .make_boot(&data, rotation)
                    .map(|b| (Cmd::UploadBoot { path: b.path.clone() }, Rendition::Boot(b))),
                _ => parts
                    .make_standby(&data, rotation)
                    .map(|(s, path)| (Cmd::UploadStandby { path: path.display().to_string() }, Rendition::Standby(s))),
            };
            let item = parts.item.id.clone();
            match made {
                Ok((cmd, r)) => BgDone::Uploaded { slot, item, made: Some(r), result: run_cmd(&cmd) },
                Err(e) => BgDone::Uploaded { slot, item, made: None, result: Err(e) },
            }
        });
    }

    fn finish_bg(&mut self, done: BgDone) {
        self.last_status_poll = None;
        match done {
            BgDone::Peeked(Ok(None)) | BgDone::BackupExported(Ok(None)) | BgDone::BackupPicked(Ok(None)) => {}
            BgDone::Peeked(Ok(Some((path, image)))) => {
                let name = file_stem(&path);
                self.add = Some(AddDialog { path, name, image, whole: false, at: 0.5, preview: None });
            }
            BgDone::Peeked(Err(e)) => self.error(format!("That file could not be opened: {e}")),

            BgDone::Added(Ok(parts)) => {
                let (id, name) = (parts.item.id.clone(), parts.item.name.clone());
                self.lib.insert(self.lib.items.len(), parts);
                self.save_library();
                self.panel = Panel::Library;
                self.select(id);
                self.reveal = true;
                self.say(format!("{name} is in your library"));
            }
            BgDone::Added(Err(e)) | BgDone::VideoMade(_, Err(e)) if e == import::CANCELLED => self.say("Cancelled"),
            BgDone::Added(Err(e)) => self.error(format!("It could not be added: {e}")),

            BgDone::Defaults(Ok(all)) => {
                for parts in all {
                    self.lib.insert(self.lib.items.len(), parts);
                }
                self.save_library();
                if let Err(e) = library::defaults_done(&self.data_dir) {
                    self.error(e);
                }
                self.select_something();
            }
            BgDone::Defaults(Err(e)) => self.error(format!("The built-in animations could not be added: {e}")),

            BgDone::VideoMade(id, Ok(v)) => {
                let cmd = self.play_cmd(&v);
                self.lib.attach(&id, Rendition::Video(v));
                self.save_library();
                self.reset_preview();
                self.send(cmd);
            }
            BgDone::VideoMade(_, Err(e)) => self.error(format!("It could not be played: {e}")),

            BgDone::Uploaded { slot, item, made, result } => {
                let id = match &made {
                    Some(Rendition::Standby(s)) => Some(s.id.clone()),
                    Some(Rendition::Boot(b)) => Some(b.id.clone()),
                    _ => None,
                };
                if let Some(r) = made {
                    self.lib.attach(&item, r);
                    self.save_library();
                    self.reset_preview();
                }
                if let Err(e) = result {
                    self.error(format!("It was not saved to the cooler: {e}"));
                    return;
                }
                match slot {
                    Slot::Startup => self.on_device.boot = id,
                    _ => self.on_device.standby = id,
                }
                self.say(match slot {
                    Slot::Startup => "Saved. Plays the next time the cooler powers on.",
                    _ => "Saved. Shows when nothing is playing.",
                });
                if let Err(e) = shared::save_on_device(&self.data_dir, &self.on_device) {
                    self.error(format!("Saved to the cooler, but the app could not note it down: {e}"));
                }
            }

            BgDone::BackupExported(Ok(Some((path, done)))) => {
                let mut msg = format!("Saved {} to {}.", count(done.items, "item"), path.display());
                if done.skipped > 0 {
                    msg += &format!(" {} left out because of missing files.", count(done.skipped, "item"));
                }
                self.backup_note = msg;
                self.say("Backup saved");
            }
            BgDone::BackupExported(Err(e)) => self.error(format!("The backup was not saved: {e}")),
            BgDone::BackupPicked(Ok(Some((path, items)))) => {
                self.picked_backup = Some(PickedBackup { path, items, replace: false });
            }
            BgDone::BackupPicked(Err(e)) | BgDone::BackupImported(Err(e), _) => {
                self.error(format!("The backup was not imported: {e}"));
            }
            BgDone::BackupImported(Ok(restored), replace) => self.apply_backup(restored, replace),
        }
    }

    // ── Library ───────────────────────────────────────────────────────────

    /// Make sure every slot has a selected item, if there are any.
    fn select_something(&mut self) {
        for slot in Slot::ALL {
            let i = slot as usize;
            if self.selected[i].as_ref().is_none_or(|id| self.lib.get(id).is_none()) {
                self.selected[i] = self.current(slot).or(self.lib.items.first()).map(|it| it.id.clone());
            }
        }
        self.reset_preview();
    }

    fn remove_selected(&mut self) {
        let Some(id) = self.selected_item().map(|it| it.id.clone()) else { return };
        let was_playing = self.current(Slot::Live).is_some_and(|it| it.id == id);
        if was_playing {
            self.send(Cmd::Stop);
            self.daemon_status.streaming = false;
        }
        self.forget_removed();
        let Some((index, parts)) = self.lib.remove(&id) else { return };
        self.save_library();
        self.say(format!("{} removed", parts.item.name));
        self.removed = Some(Removed { index, parts, was_playing, since: Instant::now() });
        self.confirm_write = false;
        self.select_something();
    }

    fn undo_remove(&mut self) {
        let Some(r) = self.removed.take() else { return };
        self.toast = None;
        let id = r.parts.item.id.clone();
        let play = r.parts.video.as_ref().filter(|_| r.was_playing).map(|v| self.play_cmd(v));
        self.lib.insert(r.index, r.parts);
        self.save_library();
        self.select(id);
        if let Some(cmd) = play {
            self.send(cmd);
        }
    }

    /// The last removal is final: delete its files.
    fn forget_removed(&mut self) {
        if let Some(r) = self.removed.take() {
            self.thumb_cache.remove(&r.parts.item.id);
            r.parts.delete_files(&self.data_dir);
        }
    }

    // ── Backup ────────────────────────────────────────────────────────────

    fn export_backup(&mut self) {
        self.forget_removed();
        let data = self.data_dir.clone();
        self.spawn_bg("Saving the backup…", None, move || BgDone::BackupExported(export_backup_task(&data)));
    }

    fn pick_backup(&mut self) {
        self.spawn_bg("Opening…", None, || {
            BgDone::BackupPicked((|| {
                let Some(path) = pick_file("Import Backup", "Backup | *.tar *.TAR")? else { return Ok(None) };
                let items = backup::peek(&path)?;
                Ok(Some((path, items)))
            })())
        });
    }

    fn import_backup(&mut self) {
        self.forget_removed();
        let Some(p) = self.picked_backup.take() else { return };
        let data = self.data_dir.clone();
        self.spawn_bg("Importing the backup…", None, move || {
            BgDone::BackupImported(backup::import(&data, &p.path), p.replace)
        });
    }

    /// Add what a backup brought. `replace` also removes everything that is not
    /// in it and takes over its settings.
    fn apply_backup(&mut self, mut r: Restored, replace: bool) {
        // Never delete anything for a backup that could not be read in full.
        let replace_all = replace && r.damaged == 0;
        let take_settings = replace || self.lib.items.is_empty();
        let in_backup: Vec<String> = r
            .items
            .iter()
            .flat_map(|it| [Some(&it.id), it.video.as_ref(), it.standby.as_ref(), it.boot.as_ref()])
            .flatten()
            .cloned()
            .collect();
        let (settings, overlay, updates) = (r.settings.take(), r.overlay.take(), r.updates.take());
        let autoplay = r.autoplay.take();
        let damaged = r.damaged;
        let added = self.lib.merge(r);
        self.toast = None;

        if replace_all {
            let keep = |it: &Item| {
                let ids = [Some(&it.id), it.video.as_ref(), it.standby.as_ref(), it.boot.as_ref()];
                ids.into_iter().flatten().any(|id| in_backup.contains(id))
            };
            let gone: Vec<String> = self.lib.items.iter().filter(|it| !keep(it)).map(|it| it.id.clone()).collect();
            if self.current(Slot::Live).is_some_and(|it| gone.contains(&it.id)) {
                self.send(Cmd::Stop);
                self.daemon_status.streaming = false;
            }
            for id in gone {
                if let Some((_, parts)) = self.lib.remove(&id) {
                    parts.delete_files(&self.data_dir);
                }
            }
        }
        self.save_library();
        self.thumb_cache.clear();
        self.select_something();

        // The daemon owns the overlay settings and the autoplay entry; write
        // them directly only when it is not running.
        let daemon = daemon_reachable();
        if take_settings {
            if let Some(settings) = settings {
                self.set_rotation(settings.rotation);
            }
            if let Some(settings) = overlay {
                if daemon {
                    self.edit_overlay(settings, true);
                } else if let Err(e) = shared::save_overlay_settings(&self.data_dir, &settings) {
                    self.error(format!("The stats settings could not be saved: {e}"));
                }
            }
            if let Some(prefs) = updates {
                self.updates.prefs = prefs;
                if let Err(e) = update::save_prefs(&self.data_dir, &prefs) {
                    self.error(format!("The update settings could not be saved: {e}"));
                }
            }
        }
        // Nothing playing: resume what the backup was playing.
        let playing = shared::load_autoplay(&self.data_dir);
        if !playing.is_some_and(|id| self.lib.videos.iter().any(|v| v.id == id)) {
            if let Some(v) = autoplay.and_then(|id| self.lib.videos.iter().find(|v| v.id == id)) {
                if daemon {
                    self.send(self.play_cmd(v));
                } else if let Err(e) = shared::save_autoplay(&self.data_dir, Some(&v.id)) {
                    self.error(format!("Error: {e}"));
                }
            }
        }

        // Anything above that failed left its message; don't hide it.
        if self.toast.is_none() {
            if damaged > 0 {
                let kept = if replace { " Nothing was removed from your library." } else { "" };
                let msg = format!("Part of the backup is damaged. {} could be added.{kept}", count(added, "item"));
                self.error(msg);
            } else if replace_all {
                self.say("Your library and settings now match the backup");
            } else if added == 0 {
                self.say("You already had everything in that backup");
            } else {
                self.say(format!("{} added from the backup", count(added, "item")));
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.instance.show_requested.swap(false, Ordering::Relaxed) {
            // Best effort: Wayland compositors may only highlight the window instead.
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        self.poll_events();
        self.poll_bg();
        self.poll_status();
        self.updates.poll();
        if self.removed.as_ref().is_some_and(|r| r.since.elapsed() >= TOAST_TIME) {
            self.forget_removed();
        }
        if self.toast.as_ref().is_some_and(|t| !t.error && t.since.elapsed() >= TOAST_TIME) {
            self.toast = None;
        }
        ctx.request_repaint_after(if self.bg_task.is_some() { Duration::from_millis(100) } else { STATUS_POLL });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.forget_removed();
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

pub fn run() {
    let Some(instance) = GuiInstance::acquire() else {
        eprintln!("th-linux-lcd: already running; brought the existing window forward");
        return;
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("TH Linux LCD")
            .with_app_id("th-linux-lcd")
            .with_inner_size([960.0, 660.0])
            .with_min_inner_size([640.0, 480.0])
            .with_resizable(true),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native("TH Linux LCD", options, Box::new(|cc| Ok(Box::new(App::new(cc, instance))))) {
        eprintln!("th-linux-lcd: cannot start the GUI: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_fit_matches_the_importer() {
        // Left half red, right half blue, twice as wide as high.
        let img = RgbImage::from_fn(200, 100, |x, _| image::Rgb(if x < 100 { [255, 0, 0] } else { [0, 0, 255] }));
        let left = fitted(&img, Fit::Fill { x: 0.0, y: 0.5 }, 50);
        assert!(left.pixels().all(|p| p.0 == [255, 0, 0]));
        let right = fitted(&img, Fit::Fill { x: 1.0, y: 0.5 }, 50);
        assert!(right.pixels().all(|p| p.0 == [0, 0, 255]));
        let whole = fitted(&img, Fit::Whole, 50);
        assert_eq!((whole.get_pixel(5, 2).0, whole.get_pixel(5, 25).0), ([0, 0, 0], [255, 0, 0]));
    }
}
