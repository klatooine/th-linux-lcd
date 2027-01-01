//! Backup files: the whole library and its settings in one `.tar`.
//!
//! Layout (the manifest always comes first):
//!
//! ```text
//! backup.json               Manifest
//! frames/<id>/fNNNNN.jpg    animation frames
//! standby/<id>.jpg          standby images
//! boot/<id>.bootanim        boot containers
//! boot/<id>.gif             their source GIFs, needed to rebuild at another rotation
//! source/<id>               original files of library items
//! ```
//!
//! A backup is untrusted input: entry names are only matched against the
//! patterns above (never used as paths), sizes are limited, and every file gets
//! the same checks as one about to be sent to the device.

use crate::library::{source_file, Item, Library, MAX_SOURCE_BYTES};
use crate::shared::{
    self, frame_file, frames_dir, BootAnim, OverlaySettings, Settings, StandbyImage, Video, MAX_BOOT_BYTES,
    MAX_STANDBY_BYTES, MAX_STREAM_FRAMES,
};
use crate::update::{self, Prefs};
use crate::usb::MAX_FRAME_BYTES;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const APP: &str = "th-linux-lcd";
/// Bump only when older versions could not restore the file correctly.
const FORMAT: u32 = 1;
const MANIFEST: &str = "backup.json";
const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;
/// Source GIFs larger than this are left out of the backup.
const MAX_GIF_BYTES: usize = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Manifest {
    app: String,
    format: u32,
    #[serde(default)]
    items: Vec<Item>,
    #[serde(default)]
    videos: Vec<Video>,
    #[serde(default)]
    standby: Vec<StandbyImage>,
    #[serde(default)]
    boot: Vec<BootAnim>,
    /// Kept loose so that settings this version cannot read (e.g. a newer
    /// overlay style) do not make the whole backup unreadable.
    #[serde(default)]
    settings: serde_json::Value,
    #[serde(default)]
    overlay: serde_json::Value,
    #[serde(default)]
    updates: serde_json::Value,
    #[serde(default)]
    autoplay: Option<String>,
}

#[derive(Debug, Default)]
pub struct Exported {
    pub items: usize,
    /// Renditions left out because their files are missing or damaged.
    pub skipped: usize,
    /// Boot animations saved without their source GIF: they restore fine but
    /// cannot be rebuilt at another screen rotation.
    pub without_source: usize,
}

/// What a backup contained that is not in the library yet. The files are
/// already in place; the caller adds the items to its lists and applies the
/// settings.
#[derive(Debug, Default)]
pub struct Restored {
    /// Every item in the backup, also those the library already had.
    pub items: Vec<Item>,
    pub videos: Vec<Video>,
    pub standby: Vec<StandbyImage>,
    pub boot: Vec<BootAnim>,
    pub settings: Option<Settings>,
    pub overlay: Option<OverlaySettings>,
    pub updates: Option<Prefs>,
    /// Animation that was playing when the backup was made.
    pub autoplay: Option<String>,
    /// Items the library already had; those are left alone.
    pub existing: usize,
    /// Items skipped because their files are missing or damaged in the backup.
    pub damaged: usize,
}

impl Restored {
    pub fn added(&self) -> usize {
        self.videos.len() + self.standby.len() + self.boot.len()
    }
}

fn standby_file(data: &Path, id: &str) -> PathBuf {
    shared::standby_dir(data).join(format!("{id}.jpg"))
}

fn boot_file(data: &Path, id: &str) -> PathBuf {
    shared::boot_dir(data).join(format!("{id}.bootanim"))
}

// ── Checks shared by export and import ───────────────────────────────────────

/// Read a regular file of at most `max` bytes.
fn read_max(path: &Path, max: usize) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= max as u64).then(|| fs::read(path).ok()).flatten()
}

fn is_gif(data: &[u8]) -> bool {
    data.starts_with(b"GIF8")
}

fn frames_ok(dir: &Path, v: &Video) -> bool {
    (1..=MAX_STREAM_FRAMES).contains(&v.frame_count)
        && (1..=v.frame_count)
            .all(|i| read_max(&frame_file(dir, i), MAX_FRAME_BYTES).is_some_and(|d| d.starts_with(&[0xFF, 0xD8])))
}

fn standby_ok(path: &Path) -> bool {
    read_max(path, MAX_STANDBY_BYTES).is_some_and(|d| shared::validate_standby_jpeg(&d).is_ok())
}

fn boot_ok(path: &Path) -> bool {
    read_max(path, MAX_BOOT_BYTES).is_some_and(|d| shared::validate_boot_container(&d).is_ok())
}

fn source_ok(path: &Path) -> bool {
    let small = fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_GIF_BYTES as u64);
    let mut head = [0u8; 4];
    small && File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && is_gif(&head)
}

fn stored_ok(data: &Path, id: &str) -> bool {
    shared::is_valid_id(id)
        && fs::metadata(source_file(data, id)).is_ok_and(|m| m.is_file() && m.len() <= MAX_SOURCE_BYTES)
}

// ── Export ───────────────────────────────────────────────────────────────────

fn add_bytes<W: Write>(tar: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> Result<(), String> {
    let mut h = tar::Header::new_gnu();
    h.set_size(bytes.len() as u64);
    h.set_mode(0o644);
    tar.append_data(&mut h, name, bytes).map_err(|e| format!("could not write the backup: {e}"))
}

fn add_file<W: Write>(tar: &mut tar::Builder<W>, name: &str, path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    add_bytes(tar, name, &bytes)
}

/// Write the library in `data` and its settings to `dest`. `dest` is only
/// replaced once the backup is complete.
pub fn export(data: &Path, dest: &Path) -> Result<Exported, String> {
    let mut lib = match Library::load(data) {
        (lib, errors) if errors.is_empty() => lib,
        (_, errors) => return Err(errors.join("; ")), // never pass off an unreadable library as an empty one
    };
    let (videos, standby, boot) = (&mut lib.videos, &mut lib.standby, &mut lib.boot);
    let total = videos.len() + standby.len() + boot.len();
    videos.retain(|v| shared::is_valid_id(&v.id) && frames_ok(&frames_dir(data, &v.id), v));
    standby.retain(|i| shared::is_valid_id(&i.id) && standby_ok(Path::new(&i.path)));
    boot.retain(|a| shared::is_valid_id(&a.id) && boot_ok(Path::new(&a.path)));
    let skipped = total - (videos.len() + standby.len() + boot.len());
    lib.reconcile();
    let mut done = Exported { items: lib.items.len(), skipped, without_source: 0 };

    let json = |r: serde_json::Result<serde_json::Value>| r.map_err(|e| e.to_string());
    let manifest = Manifest {
        app: APP.into(),
        format: FORMAT,
        settings: json(serde_json::to_value(shared::load_settings(data)))?,
        overlay: json(serde_json::to_value(shared::load_overlay_settings(data)))?,
        updates: json(serde_json::to_value(update::load_prefs(data)))?,
        autoplay: shared::load_autoplay(data),
        items: lib.items,
        videos: lib.videos,
        standby: lib.standby,
        boot: lib.boot,
    };

    let mut part = dest.file_name().ok_or("invalid file name")?.to_os_string();
    part.push(".part");
    let part = dest.with_file_name(part);
    let mut write = || -> Result<(), String> {
        let io = |e: std::io::Error| format!("could not write {}: {e}", dest.display());
        let mut tar = tar::Builder::new(BufWriter::new(File::create(&part).map_err(io)?));
        add_bytes(&mut tar, MANIFEST, &serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?)?;
        for v in &manifest.videos {
            let dir = frames_dir(data, &v.id);
            for i in 1..=v.frame_count {
                add_file(&mut tar, &format!("frames/{}/f{i:05}.jpg", v.id), &frame_file(&dir, i))?;
            }
        }
        for img in &manifest.standby {
            add_file(&mut tar, &format!("standby/{}.jpg", img.id), Path::new(&img.path))?;
        }
        for a in &manifest.boot {
            add_file(&mut tar, &format!("boot/{}.bootanim", a.id), Path::new(&a.path))?;
            let source = Path::new(&a.source_gif);
            let kept = manifest.items.iter().any(|it| it.boot.as_ref() == Some(&a.id) && stored_ok(data, &it.id));
            if kept {
                // stored once, with the item
            } else if source_ok(source) {
                add_file(&mut tar, &format!("boot/{}.gif", a.id), source)?;
            } else {
                done.without_source += 1;
            }
        }
        for it in manifest.items.iter().filter(|it| stored_ok(data, &it.id)) {
            add_file(&mut tar, &format!("source/{}", it.id), &source_file(data, &it.id))?;
        }
        let file = tar.into_inner().map_err(io)?.into_inner().map_err(|e| io(e.into_error()))?;
        file.sync_all().map_err(io)?;
        fs::rename(&part, dest).map_err(io)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })?;
    Ok(done)
}

// ── Import ───────────────────────────────────────────────────────────────────

/// Staging folder, removed on every exit path.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Map an archive entry to its place under `root` and its size limit, if it is
/// a file of an item in `wanted`.
fn entry_target(
    name: &str,
    root: &Path,
    wanted: &HashSet<String>,
    items: &HashSet<String>,
) -> Option<(PathBuf, usize)> {
    let parts: Vec<&str> = name.split('/').collect();
    let known = |id: &str| wanted.contains(id);
    match parts[..] {
        ["frames", id, file] if known(id) => {
            let i: usize = file.strip_prefix('f')?.strip_suffix(".jpg")?.parse().ok()?;
            (1..=MAX_STREAM_FRAMES).contains(&i).then(|| (frame_file(&frames_dir(root, id), i), MAX_FRAME_BYTES))
        }
        ["standby", file] => {
            let id = file.strip_suffix(".jpg").filter(|id| known(id))?;
            Some((standby_file(root, id), MAX_STANDBY_BYTES))
        }
        ["source", id] if items.contains(id) => Some((source_file(root, id), MAX_SOURCE_BYTES as usize)),
        ["boot", file] => {
            if let Some(id) = file.strip_suffix(".bootanim").filter(|id| known(id)) {
                return Some((boot_file(root, id), MAX_BOOT_BYTES));
            }
            let id = file.strip_suffix(".gif").filter(|id| known(id))?;
            Some((shared::boot_source(root, id), MAX_GIF_BYTES))
        }
        _ => None,
    }
}

/// Read a whole entry; None if it is too big or cut short.
fn read_entry<R: Read>(entry: &mut tar::Entry<R>, max: usize) -> Option<Vec<u8>> {
    let size = entry.size();
    if !entry.header().entry_type().is_file() || size > max as u64 {
        return None;
    }
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).ok()?;
    (buf.len() as u64 == size).then_some(buf)
}

/// Thumbnails go straight to the GPU, so refuse oversized ones.
fn safe_thumbnail(b64: String) -> String {
    match shared::decode_thumbnail(&b64) {
        Some((_, [w, h])) if w <= 96 && h <= 96 => b64,
        _ => String::new(),
    }
}

fn move_into(from: &Path, to: &Path) -> Result<(), String> {
    let result = (|| {
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir)?;
        }
        if to.is_dir() {
            fs::remove_dir_all(to)?; // leftovers of a broken item
        }
        fs::rename(from, to)
    })();
    result.map_err(|e| format!("could not write {}: {e}", to.display()))
}

const NOT_A_BACKUP: &str = "this is not a TH Linux LCD backup";

fn read_manifest<R: Read>(first: Option<std::io::Result<tar::Entry<R>>>) -> Result<Manifest, String> {
    let mut first = first.and_then(Result::ok).ok_or(NOT_A_BACKUP)?;
    if first.path_bytes().as_ref() != MANIFEST.as_bytes() {
        return Err(NOT_A_BACKUP.into());
    }
    let text = read_entry(&mut first, MAX_MANIFEST_BYTES).ok_or("the backup is damaged")?;
    // Check the version before the rest, which a newer format may have changed.
    let head: serde_json::Value = serde_json::from_slice(&text).map_err(|_| "the backup is damaged")?;
    if head["app"] != APP {
        return Err(NOT_A_BACKUP.into());
    }
    if head["format"].as_u64().is_none_or(|f| f > u64::from(FORMAT)) {
        return Err("this backup was made by a newer version of the app; update first".into());
    }
    let mut m: Manifest = serde_json::from_value(head).map_err(|e| format!("the backup is damaged: {e}"))?;
    // Backups made before items existed have none.
    let mut lib = Library { items: m.items, videos: m.videos, standby: m.standby, boot: m.boot };
    lib.reconcile();
    Library { items: m.items, videos: m.videos, standby: m.standby, boot: m.boot } = lib;
    Ok(m)
}

fn open(src: &Path) -> Result<tar::Archive<BufReader<File>>, String> {
    let file = File::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
    Ok(tar::Archive::new(BufReader::new(file)))
}

/// How many library items a backup holds, without unpacking it.
pub fn peek(src: &Path) -> Result<usize, String> {
    let mut archive = open(src)?;
    let first = archive.entries().map_err(|e| e.to_string())?.next();
    Ok(read_manifest(first)?.items.len())
}

/// Unpack the items of backup `src` that the library in `data` does not have.
/// Nothing in the library is removed or changed.
pub fn import(data: &Path, src: &Path) -> Result<Restored, String> {
    let mut archive = open(src)?;
    let mut entries = archive.entries().map_err(|e| e.to_string())?;
    let m = read_manifest(entries.next())?;
    let item_ids: HashSet<String> = m.items.iter().map(|it| it.id.clone()).collect();

    // Items whose files are intact are kept as they are.
    let have: HashSet<String> = {
        let videos = shared::load_videos(data).0;
        let standby = shared::load_standby(data).0;
        let boot = shared::load_boot(data).0;
        let videos = videos.into_iter().filter(|v| frames_ok(&frames_dir(data, &v.id), v)).map(|v| v.id);
        let standby = standby.into_iter().filter(|i| standby_ok(Path::new(&i.path))).map(|i| i.id);
        let boot = boot.into_iter().filter(|a| boot_ok(Path::new(&a.path))).map(|a| a.id);
        videos.chain(standby).chain(boot).collect()
    };
    let total = m.videos.len() + m.standby.len() + m.boot.len();
    let ids = m.videos.iter().map(|v| &v.id).chain(m.standby.iter().map(|i| &i.id)).chain(m.boot.iter().map(|a| &a.id));
    let mut existing = 0;
    let mut wanted = HashSet::new();
    for id in ids {
        if have.contains(id) {
            existing += 1;
        } else if shared::is_valid_id(id) {
            wanted.insert(id.clone());
        }
    }

    // Unpack next to the library, so that moving the files in is a rename. The
    // GUI is single-instance: an existing folder is from an interrupted import.
    let stage = Staging(data.join("restore.tmp"));
    let _ = fs::remove_dir_all(&stage.0);
    for entry in entries {
        // A cut-off file: keep what came before; incomplete items are skipped below.
        let Ok(mut entry) = entry else { break };
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let Some((path, max)) = entry_target(&name, &stage.0, &wanted, &item_ids) else { continue };
        let Some(bytes) = read_entry(&mut entry, max) else { continue };
        let write = || {
            fs::create_dir_all(path.parent().unwrap_or(&stage.0))?;
            fs::write(&path, &bytes)
        };
        write().map_err(|e| format!("could not unpack the backup: {e}"))?;
    }

    // `wanted.remove` also drops duplicate ids in a hand-made manifest.
    let mut out = Restored { existing, ..Default::default() };
    for mut v in m.videos {
        let staged = frames_dir(&stage.0, &v.id);
        let fps = shared::sanitize_fps(v.fps);
        if let (true, Some(fps)) = (wanted.remove(&v.id) && frames_ok(&staged, &v), fps) {
            move_into(&staged, &frames_dir(data, &v.id))?;
            v.fps = fps;
            v.thumbnail = safe_thumbnail(v.thumbnail);
            out.videos.push(v);
        }
    }
    for mut img in m.standby {
        let staged = standby_file(&stage.0, &img.id);
        if wanted.remove(&img.id) && standby_ok(&staged) {
            let path = standby_file(data, &img.id);
            move_into(&staged, &path)?;
            img.path = path.display().to_string();
            img.thumbnail = safe_thumbnail(img.thumbnail);
            out.standby.push(img);
        }
    }
    for mut a in m.boot {
        let staged = boot_file(&stage.0, &a.id);
        if wanted.remove(&a.id) && boot_ok(&staged) {
            let path = boot_file(data, &a.id);
            move_into(&staged, &path)?;
            a.path = path.display().to_string();
            let source = shared::boot_source(&stage.0, &a.id);
            if source_ok(&source) {
                let kept = shared::boot_source(data, &a.id);
                move_into(&source, &kept)?;
                a.source_gif = kept.display().to_string();
            }
            a.rotation = shared::normalize_rotation(a.rotation);
            a.thumbnail = safe_thumbnail(a.thumbnail);
            out.boot.push(a);
        }
    }
    out.damaged = total - existing - out.added();
    if out.damaged > 0 && out.added() + existing == 0 {
        return Err("the backup is damaged; nothing could be restored".into());
    }

    for it in &m.items {
        let (staged, kept) = (source_file(&stage.0, &it.id), source_file(data, &it.id));
        if staged.is_file() && !kept.exists() {
            move_into(&staged, &kept)?;
        }
    }
    out.items = m.items;

    out.settings = serde_json::from_value::<Settings>(m.settings)
        .ok()
        .map(|s| Settings { rotation: shared::normalize_rotation(s.rotation) });
    out.overlay = serde_json::from_value::<OverlaySettings>(m.overlay).ok().map(OverlaySettings::sanitized);
    // A missing value is null, which is no Prefs: the current ones stay.
    out.updates = serde_json::from_value(m.updates).ok();
    out.autoplay = m.autoplay.filter(|id| have.contains(id) || out.videos.iter().any(|v| &v.id == id));
    Ok(out)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::{OverlayStyle, LCD_SIZE};
    use uuid::Uuid;

    struct Lib(PathBuf);

    impl Lib {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("th-lcd-backup-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Lib {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn jpeg() -> Vec<u8> {
        let mut out = Vec::new();
        image::RgbImage::new(LCD_SIZE, LCD_SIZE)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg)
            .unwrap();
        out
    }

    /// A library with one item of each kind and non-default settings.
    fn sample() -> (Lib, Video, StandbyImage, BootAnim) {
        let lib = Lib::new();
        let d = &lib.0;
        let jpg = jpeg();
        let id = || Uuid::new_v4().to_string();
        let v = Video {
            id: id(),
            name: "anim".into(),
            source_path: "/gone.gif".into(),
            frame_count: 2,
            fps: 12.0,
            rotation: 0,
            thumbnail: shared::thumbnail_from_bytes(&jpg),
        };
        let dir = frames_dir(d, &v.id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(frame_file(&dir, 1), &jpg).unwrap();
        fs::write(frame_file(&dir, 2), &jpg).unwrap();

        fs::create_dir(shared::standby_dir(d)).unwrap();
        fs::create_dir(shared::boot_dir(d)).unwrap();
        let sid = id();
        let s = StandbyImage {
            path: standby_file(d, &sid).display().to_string(),
            id: sid,
            name: "idle".into(),
            thumbnail: String::new(),
        };
        fs::write(&s.path, &jpg).unwrap();
        let bid = id();
        let gif = d.join("my source.gif");
        fs::write(&gif, b"GIF89a source").unwrap();
        let b = BootAnim {
            path: boot_file(d, &bid).display().to_string(),
            id: bid,
            name: "boot".into(),
            source_gif: gif.display().to_string(),
            frame_count: shared::BOOT_FRAMES,
            fps: 12.5,
            rotation: 90,
            thumbnail: String::new(),
        };
        fs::write(&b.path, shared::build_boot_container(&vec![jpg; shared::BOOT_FRAMES], 12.5).unwrap()).unwrap();

        shared::save_videos(d, std::slice::from_ref(&v)).unwrap();
        shared::save_standby(d, std::slice::from_ref(&s)).unwrap();
        shared::save_boot(d, std::slice::from_ref(&b)).unwrap();
        shared::save_settings(d, &Settings { rotation: 270 }).unwrap();
        shared::save_autoplay(d, Some(&v.id)).unwrap();
        update::save_prefs(d, &Prefs { check: false, auto_install: true }).unwrap();
        let overlay = OverlaySettings { enabled: true, style: OverlayStyle::Saiyan, ..Default::default() };
        shared::save_overlay_settings(d, &overlay).unwrap();
        (lib, v, s, b)
    }

    #[test]
    fn round_trip_into_a_new_library() {
        let (lib, v, s, b) = sample();
        let file = lib.0.join("b.tar");
        let e = export(&lib.0, &file).unwrap();
        assert_eq!((e.items, e.skipped, e.without_source), (3, 0, 0));
        assert!(!lib.0.join("b.tar.part").exists());

        let new = Lib::new();
        let r = import(&new.0, &file).unwrap();
        assert_eq!((r.added(), r.existing, r.damaged), (3, 0, 0));
        assert_eq!(r.settings, Some(Settings { rotation: 270 }));
        assert_eq!(r.overlay.unwrap().style, OverlayStyle::Saiyan);
        assert_eq!(r.updates, Some(Prefs { check: false, auto_install: true }));
        assert_eq!(r.autoplay.as_ref(), Some(&v.id));
        assert!(!r.videos[0].thumbnail.is_empty());
        for i in 1..=2 {
            let (a, b) = (frame_file(&frames_dir(&lib.0, &v.id), i), frame_file(&frames_dir(&new.0, &v.id), i));
            assert_eq!(fs::read(a).unwrap(), fs::read(b).unwrap());
        }
        // Paths point into the new library, including the source GIF.
        for (old, restored) in
            [(&s.path, &r.standby[0].path), (&b.path, &r.boot[0].path), (&b.source_gif, &r.boot[0].source_gif)]
        {
            assert!(Path::new(restored).starts_with(&new.0), "{restored}");
            assert_eq!(fs::read(old).unwrap(), fs::read(restored).unwrap());
        }
        assert_eq!(r.boot[0].rotation, 90);
        assert!(!new.0.join("restore.tmp").exists());
    }

    #[test]
    fn keeps_existing_items_and_repairs_broken_ones() {
        let (lib, v, ..) = sample();
        let file = lib.0.join("b.tar");
        export(&lib.0, &file).unwrap();
        let r = import(&lib.0, &file).unwrap();
        assert_eq!((r.added(), r.existing, r.damaged), (0, 3, 0));

        fs::remove_file(frame_file(&frames_dir(&lib.0, &v.id), 2)).unwrap();
        let r = import(&lib.0, &file).unwrap();
        assert_eq!((r.videos.len(), r.added(), r.existing), (1, 1, 2));
        assert!(frames_ok(&frames_dir(&lib.0, &v.id), &v));
    }

    #[test]
    fn export_skips_broken_items_and_refuses_a_corrupt_library() {
        let (lib, _, s, b) = sample();
        fs::remove_file(&s.path).unwrap();
        fs::remove_file(&b.source_gif).unwrap();
        let file = lib.0.join("b.tar");
        let e = export(&lib.0, &file).unwrap();
        assert_eq!((e.items, e.skipped, e.without_source), (2, 1, 1));

        let before = fs::read(&file).unwrap();
        fs::write(lib.0.join("videos.json"), "{ nope").unwrap();
        assert!(export(&lib.0, &file).unwrap_err().contains("corrupt"));
        assert_eq!(fs::read(&file).unwrap(), before, "the previous backup must survive");
    }

    #[test]
    fn truncated_backup_restores_the_complete_items() {
        let (lib, ..) = sample();
        let file = lib.0.join("b.tar");
        export(&lib.0, &file).unwrap();
        // Cut inside the boot container, after the animation and the standby image.
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() - 20_000]).unwrap();
        let new = Lib::new();
        let r = import(&new.0, &file).unwrap();
        assert_eq!((r.videos.len(), r.standby.len(), r.boot.len(), r.damaged), (1, 1, 0, 1));
        assert!(!new.0.join("boot").exists());
    }

    #[test]
    fn items_and_their_sources_are_restored() {
        let (lib, v, s, b) = sample();
        let item = Item {
            id: Uuid::new_v4().to_string(),
            name: "one".into(),
            fit: crate::import::Fit::Fill { x: 0.25, y: 0.5 },
            video: Some(v.id.clone()),
            standby: Some(s.id.clone()),
            boot: Some(b.id.clone()),
        };
        shared::save_items(&lib.0, std::slice::from_ref(&item)).unwrap();
        fs::create_dir(lib.0.join("sources")).unwrap();
        fs::write(source_file(&lib.0, &item.id), b"GIF89a original").unwrap();
        let file = lib.0.join("b.tar");
        assert_eq!(export(&lib.0, &file).unwrap().items, 1);
        assert_eq!(peek(&file).unwrap(), 1);

        let new = Lib::new();
        let mut library = Library::default();
        assert_eq!(library.merge(import(&new.0, &file).unwrap()), 1);
        assert_eq!(library.items, std::slice::from_ref(&item));
        assert_eq!(fs::read(source_file(&new.0, &item.id)).unwrap(), b"GIF89a original");
        library.save(&new.0).unwrap();
        // Again: nothing new, nothing twice.
        assert_eq!(library.merge(import(&new.0, &file).unwrap()), 0);
        assert_eq!((library.items.len(), library.videos.len()), (1, 1));
    }

    #[test]
    fn rejects_other_files_and_newer_formats() {
        let lib = Lib::new();
        let file = lib.0.join("b.tar");
        fs::write(&file, b"GIF89a not a tar").unwrap();
        assert!(import(&lib.0, &file).unwrap_err().contains("not a TH Linux LCD backup"));

        for (json, expect) in
            [(r#"{"app":"other","format":1}"#, "not a"), (r#"{"app":"th-linux-lcd","format":2}"#, "newer")]
        {
            let mut tar = tar::Builder::new(File::create(&file).unwrap());
            add_bytes(&mut tar, MANIFEST, json.as_bytes()).unwrap();
            tar.finish().unwrap();
            assert!(import(&lib.0, &file).unwrap_err().contains(expect));
        }
    }

    #[test]
    fn entry_names_cannot_escape() {
        let id = Uuid::new_v4().to_string();
        let wanted = HashSet::from([id.clone()]);
        let items = HashSet::from([Uuid::new_v4().to_string()]);
        let root = Path::new("/r");
        let t = |n: &str| entry_target(n, root, &wanted, &items).map(|(p, _)| p);
        assert_eq!(t(&format!("frames/{id}/f00001.jpg")), Some(root.join(format!("frames/{id}/f00001.jpg"))));
        assert_eq!(t(&format!("frames/{id}/f{:05}.jpg", MAX_STREAM_FRAMES + 1)), None);
        assert_eq!(t(&format!("frames/{id}/../../x.jpg")), None);
        assert_eq!(t("../standby/x.jpg"), None);
        assert_eq!(t("standby/..jpg"), None);
        assert_eq!(t("/etc/passwd"), None);
        assert_eq!(t(&format!("boot/{}.gif", Uuid::new_v4())), None, "not in the manifest");
        let item = items.iter().next().unwrap();
        assert_eq!(t(&format!("source/{item}")), Some(source_file(root, item)));
        assert_eq!(t(&format!("source/{id}")), None, "not an item");
        assert_eq!(t("source/../library.json"), None);
    }
}
