//! The library: every GIF or picture the user added, once, whatever it is used for.
//!
//! An [`Item`] ties together up to three *renditions* of the same source: the
//! frames streamed live ([`Video`]), the picture shown when idle
//! ([`StandbyImage`]) and the startup animation ([`BootAnim`]). Adding an item
//! makes the live one; the others are made the first time they are needed.
//!
//! `library.json` only holds the items. The renditions stay in the lists the
//! daemon and the tray read (`videos.json`, `standby.json`, `boot.json`), so a
//! library from before `library.json` existed is picked up as it is.

use crate::import::{self, Control, Fit};
use crate::shared::{self, frame_file, frames_dir, BootAnim, StandbyImage, Video};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Source files larger than this are refused (they are copied into the library).
pub const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
/// A single frame does not need to be streamed any faster.
const STILL_FPS: f32 = 5.0;
/// Present once the built-in animations were added, so removed ones stay removed.
const DEFAULTS_ADDED: &str = "defaults-added";

/// Animations every library starts with: id, name, GIF. The ids are fixed so
/// that importing a backup from another PC does not duplicate them.
const DEFAULTS: [(&str, &str, &[u8]); 6] = [
    ("7cdfa637-bfc0-4f93-a27e-ea78e0a76236", "Evening sea", include_bytes!("../assets/animations/evening-sea.gif")),
    ("6479065b-c4fa-478a-8db3-9fc4238374ab", "Campfire", include_bytes!("../assets/animations/campfire.gif")),
    ("4cdbc0b3-c911-4474-97d2-5bef285492be", "City rain", include_bytes!("../assets/animations/city-rain.gif")),
    ("5314cd35-c121-4c62-b828-a64c808a951d", "Lava lamp", include_bytes!("../assets/animations/lava-lamp.gif")),
    ("663f8346-e38b-4df1-897a-d2a3dcee5fa1", "Ringed planet", include_bytes!("../assets/animations/ringed-planet.gif")),
    ("6bfe706f-e05f-48be-81db-e7831cebc5d2", "Aurora", include_bytes!("../assets/animations/aurora.gif")),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// How the source is fitted into the square LCD image.
    #[serde(default)]
    pub fit: Fit,
    /// Ids of the renditions made so far.
    #[serde(default)]
    pub video: Option<String>,
    #[serde(default)]
    pub standby: Option<String>,
    #[serde(default)]
    pub boot: Option<String>,
}

impl Item {
    fn is_empty(&self) -> bool {
        self.video.is_none() && self.standby.is_none() && self.boot.is_none()
    }
}

/// A rendition that was just made.
#[derive(Debug, Clone)]
pub enum Rendition {
    Video(Video),
    Standby(StandbyImage),
    Boot(BootAnim),
}

/// An item with its renditions, detached from the library: what background
/// work needs, and what is kept to undo a removal.
#[derive(Debug, Clone)]
pub struct Parts {
    pub item: Item,
    pub video: Option<Video>,
    pub standby: Option<StandbyImage>,
    pub boot: Option<BootAnim>,
}

#[derive(Debug, Default)]
pub struct Library {
    pub items: Vec<Item>,
    pub videos: Vec<Video>,
    pub standby: Vec<StandbyImage>,
    pub boot: Vec<BootAnim>,
}

/// Where the library keeps its own copy of an item's source file.
pub fn source_file(data: &Path, id: &str) -> PathBuf {
    data.join("sources").join(id)
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn take<T>(list: &mut Vec<T>, pred: impl Fn(&T) -> bool) -> Option<T> {
    list.iter().position(pred).map(|i| list.remove(i))
}

fn put<T>(list: &mut Vec<T>, new: T, same: impl Fn(&T, &T) -> bool) {
    match list.iter().position(|old| same(old, &new)) {
        Some(i) => list[i] = new,
        None => list.push(new),
    }
}

impl Library {
    pub fn load(data: &Path) -> (Self, Vec<String>) {
        let (items, e0) = shared::load_items(data);
        let (videos, e1) = shared::load_videos(data);
        let (standby, e2) = shared::load_standby(data);
        let (boot, e3) = shared::load_boot(data);
        let mut lib = Self { items, videos, standby, boot };
        lib.reconcile();
        (lib, [e0, e1, e2, e3].into_iter().flatten().collect())
    }

    pub fn save(&self, data: &Path) -> Result<(), String> {
        shared::save_videos(data, &self.videos)?;
        shared::save_standby(data, &self.standby)?;
        shared::save_boot(data, &self.boot)?;
        shared::save_items(data, &self.items)
    }

    /// Make the items match the renditions: drop references to renditions that
    /// are gone, and give each rendition no item refers to an item of its own.
    /// This is also how a library from an older version is converted.
    pub fn reconcile(&mut self) {
        let (videos, standby, boot) = (&self.videos, &self.standby, &self.boot);
        for it in &mut self.items {
            it.video.take_if(|id| !videos.iter().any(|v| v.id == *id));
            it.standby.take_if(|id| !standby.iter().any(|s| s.id == *id));
            it.boot.take_if(|id| !boot.iter().any(|b| b.id == *id));
        }
        self.items.retain(|it| shared::is_valid_id(&it.id) && !it.is_empty());

        let item = |id: &str, name: &str| Item {
            id: id.into(),
            name: name.into(),
            fit: Fit::Stretch, // what older versions did
            video: None,
            standby: None,
            boot: None,
        };
        for v in videos {
            if !self.items.iter().any(|it| it.video.as_ref() == Some(&v.id)) {
                self.items.push(Item { video: Some(v.id.clone()), ..item(&v.id, &v.name) });
            }
        }
        for s in standby {
            if !self.items.iter().any(|it| it.standby.as_ref() == Some(&s.id)) {
                self.items.push(Item { standby: Some(s.id.clone()), ..item(&s.id, &s.name) });
            }
        }
        for b in boot {
            if self.items.iter().any(|it| it.boot.as_ref() == Some(&b.id)) {
                continue;
            }
            // The same GIF added to both the old Animation and Boot tabs is one item.
            let twin = self.items.iter_mut().find(|it| {
                it.boot.is_none()
                    && !b.source_gif.is_empty()
                    && videos.iter().any(|v| it.video.as_ref() == Some(&v.id) && v.source_path == b.source_gif)
            });
            match twin {
                Some(it) => it.boot = Some(b.id.clone()),
                None => self.items.push(Item { boot: Some(b.id.clone()), ..item(&b.id, &b.name) }),
            }
        }
        // Hand-edited or damaged files only: ids name files, so they must be unique.
        let mut seen = std::collections::HashSet::new();
        self.items.retain(|it| shared::is_valid_id(&it.id) && seen.insert(it.id.clone()));
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|it| it.id == id)
    }

    pub fn video(&self, it: &Item) -> Option<&Video> {
        self.videos.iter().find(|v| it.video.as_ref() == Some(&v.id))
    }

    pub fn standby(&self, it: &Item) -> Option<&StandbyImage> {
        self.standby.iter().find(|s| it.standby.as_ref() == Some(&s.id))
    }

    pub fn boot(&self, it: &Item) -> Option<&BootAnim> {
        self.boot.iter().find(|b| it.boot.as_ref() == Some(&b.id))
    }

    /// The item that has this rendition.
    pub fn by_rendition(&self, id: &str) -> Option<&Item> {
        let is = |r: &Option<String>| r.as_deref() == Some(id);
        self.items.iter().find(|it| is(&it.video) || is(&it.standby) || is(&it.boot))
    }

    /// Base64 thumbnail, from whichever rendition has one.
    pub fn thumbnail(&self, it: &Item) -> &str {
        [
            self.video(it).map(|v| &v.thumbnail),
            self.standby(it).map(|s| &s.thumbnail),
            self.boot(it).map(|b| &b.thumbnail),
        ]
        .into_iter()
        .flatten()
        .find(|t| !t.is_empty())
        .map_or("", |t| t)
    }

    pub fn parts(&self, id: &str) -> Option<Parts> {
        let item = self.get(id)?.clone();
        Some(Parts {
            video: self.video(&item).cloned(),
            standby: self.standby(&item).cloned(),
            boot: self.boot(&item).cloned(),
            item,
        })
    }

    /// Store a rendition made for item `id`, replacing an older one.
    pub fn attach(&mut self, id: &str, r: Rendition) {
        let Some(it) = self.items.iter_mut().find(|it| it.id == id) else { return };
        match r {
            Rendition::Video(v) => {
                it.video = Some(v.id.clone());
                put(&mut self.videos, v, |a, b| a.id == b.id);
            }
            Rendition::Standby(s) => {
                it.standby = Some(s.id.clone());
                put(&mut self.standby, s, |a, b| a.id == b.id);
            }
            Rendition::Boot(b) => {
                it.boot = Some(b.id.clone());
                // A rebuild for another rotation is a new file under the same id.
                if let Some(old) = self.boot.iter().find(|o| o.id == b.id && o.path != b.path) {
                    let _ = fs::remove_file(&old.path);
                }
                put(&mut self.boot, b, |a, b| a.id == b.id);
            }
        }
    }

    /// Put an item (new, or removed earlier) at `index`.
    pub fn insert(&mut self, index: usize, p: Parts) {
        self.videos.extend(p.video);
        self.standby.extend(p.standby);
        self.boot.extend(p.boot);
        self.items.insert(index.min(self.items.len()), p.item);
    }

    /// Add what a backup brought. Returns how many items are new.
    pub fn merge(&mut self, r: crate::backup::Restored) -> usize {
        let before = self.items.len();
        for v in r.videos {
            put(&mut self.videos, v, |a, b| a.id == b.id);
        }
        for s in r.standby {
            put(&mut self.standby, s, |a, b| a.id == b.id);
        }
        for b in r.boot {
            put(&mut self.boot, b, |a, b| a.id == b.id);
        }
        for new in r.items {
            // A rendition can already belong to another item here.
            let free = |lib: &Self, id: Option<String>| id.filter(|id| lib.by_rendition(id).is_none());
            let (video, standby, boot) = (free(self, new.video), free(self, new.standby), free(self, new.boot));
            match self.items.iter_mut().find(|it| it.id == new.id) {
                Some(it) => {
                    it.video = it.video.take().or(video);
                    it.standby = it.standby.take().or(standby);
                    it.boot = it.boot.take().or(boot);
                }
                None => self.items.push(Item { video, standby, boot, ..new }),
            }
        }
        self.reconcile();
        self.items.len() - before
    }

    /// Take an item out of the library. Its files stay until [`Parts::delete_files`].
    pub fn remove(&mut self, id: &str) -> Option<(usize, Parts)> {
        let index = self.items.iter().position(|it| it.id == id)?;
        let item = self.items.remove(index);
        let video = take(&mut self.videos, |v| item.video.as_ref() == Some(&v.id));
        let standby = take(&mut self.standby, |s| item.standby.as_ref() == Some(&s.id));
        let boot = take(&mut self.boot, |b| item.boot.as_ref() == Some(&b.id));
        Some((index, Parts { item, video, standby, boot }))
    }
}

impl Parts {
    pub fn delete_files(&self, data: &Path) {
        let valid = |id: &str| shared::is_valid_id(id);
        if let Some(v) = self.video.as_ref().filter(|v| valid(&v.id)) {
            let _ = fs::remove_dir_all(frames_dir(data, &v.id));
            let _ = fs::remove_dir_all(shared::rotated_frames_dir(data, &v.id));
        }
        if let Some(s) = self.standby.as_ref().filter(|s| valid(&s.id)) {
            let _ = fs::remove_file(&s.path);
            for r in [90, 180, 270] {
                let _ = fs::remove_file(rotated_standby(data, &s.id, r));
            }
        }
        if let Some(b) = self.boot.as_ref().filter(|b| valid(&b.id)) {
            let _ = fs::remove_file(&b.path);
            let _ = fs::remove_file(shared::boot_source(data, &b.id));
        }
        if valid(&self.item.id) {
            let _ = fs::remove_file(source_file(data, &self.item.id));
        }
    }

    /// The best file to make another rendition from.
    fn source(&self, data: &Path) -> Result<PathBuf, String> {
        let kept = source_file(data, &self.item.id);
        let original = self.video.as_ref().map(|v| PathBuf::from(&v.source_path));
        let boot_gif = self.boot.as_ref().map(|b| PathBuf::from(&b.source_gif));
        if let Some(p) = [Some(kept.clone()), original, boot_gif].into_iter().flatten().find(|p| p.is_file()) {
            return Ok(p);
        }
        // Added by an older version and the GIF is gone: its frames are still here.
        if let Some(v) = &self.video {
            import::gif_from_frames(&frames_dir(data, &v.id), v.frame_count, v.fps, &kept)?;
            return Ok(kept);
        }
        if let Some(s) = self.standby.as_ref().filter(|s| Path::new(&s.path).is_file()) {
            return Ok(PathBuf::from(&s.path));
        }
        Err(format!("the original file of \"{}\" is gone; add it again", self.item.name))
    }

    /// The frames to stream, made now if this item has none yet.
    pub fn make_video(&self, data: &Path, ctl: &Control) -> Result<Video, String> {
        match &self.video {
            Some(v) => Ok(v.clone()),
            None => build_video(data, new_id(), &self.source(data)?, &self.item.name, self.item.fit, ctl),
        }
    }

    /// The idle picture (made now if needed) and the file to send for `rotation`.
    pub fn make_standby(&self, data: &Path, rotation: i32) -> Result<(StandbyImage, PathBuf), String> {
        let img = match &self.standby {
            Some(s) if Path::new(&s.path).is_file() => s.clone(),
            _ => {
                let src = self.source(data)?;
                let dir = shared::standby_dir(data);
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let id = new_id();
                let dest = dir.join(format!("{id}.jpg"));
                import::import_standby(&src, &dest, 0, self.item.fit, &Control::default())?;
                StandbyImage {
                    name: self.item.name.clone(),
                    path: dest.display().to_string(),
                    thumbnail: shared::make_thumbnail(&dest),
                    id,
                }
            }
        };
        if rotation == 0 {
            let path = PathBuf::from(&img.path);
            return Ok((img, path));
        }
        let rotated = rotated_standby(data, &img.id, rotation);
        import::import_standby(Path::new(&img.path), &rotated, rotation, Fit::Stretch, &Control::default())?;
        Ok((img, rotated))
    }

    /// The startup animation at `rotation`, built now unless it already is.
    pub fn make_boot(&self, data: &Path, rotation: i32) -> Result<BootAnim, String> {
        if let Some(b) = self.boot.as_ref().filter(|b| b.rotation == rotation && Path::new(&b.path).is_file()) {
            return Ok(b.clone());
        }
        let src = self.source(data)?;
        let dir = shared::boot_dir(data);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // A file of its own, so the old entry still matches its file if anything fails.
        let id = self.boot.as_ref().map_or_else(new_id, |b| b.id.clone());
        let path = dir.join(format!("{id}-rot{rotation}.bootanim"));
        let (frame_count, fps, thumbnail) =
            import::build_boot_from_gif(&src, rotation, &path, self.item.fit, &Control::default())?;
        Ok(BootAnim {
            name: self.item.name.clone(),
            path: path.display().to_string(),
            source_gif: src.display().to_string(),
            frame_count,
            fps,
            rotation,
            thumbnail,
            id,
        })
    }
}

fn rotated_standby(data: &Path, id: &str, rotation: i32) -> PathBuf {
    shared::standby_dir(data).join(format!("{id}-rot{rotation}.jpg"))
}

fn build_video(data: &Path, id: String, src: &Path, name: &str, fit: Fit, ctl: &Control) -> Result<Video, String> {
    let dir = frames_dir(data, &id);
    let (n, fps) = import::import_video(src, &dir, fit, ctl)?;
    Ok(Video {
        name: name.into(),
        source_path: src.display().to_string(),
        frame_count: n,
        fps: if n == 1 { STILL_FPS } else { fps },
        rotation: 0,
        thumbnail: shared::make_thumbnail(&frame_file(&dir, 1)),
        id,
    })
}

/// Refuse a file that is too large for the library.
pub fn check_size(src: &Path) -> Result<(), String> {
    let size = fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?.len();
    if size > MAX_SOURCE_BYTES {
        return Err(format!("the file is larger than {} MB", MAX_SOURCE_BYTES / 1024 / 1024));
    }
    Ok(())
}

/// Copy `src` into the library and make its live rendition.
pub fn add(data: &Path, src: &Path, name: &str, fit: Fit, ctl: &Control) -> Result<Parts, String> {
    check_size(src)?;
    add_source(data, new_id(), name, fit, ctl, |kept| fs::copy(src, kept).map(drop))
}

/// Make the built-in animations that are not in `have`. This takes a few
/// seconds: run it off the UI thread, then save the library and call
/// [`defaults_done`].
pub fn add_defaults(data: &Path, have: &[String]) -> Result<Vec<Parts>, String> {
    let missing = DEFAULTS.iter().filter(|(id, ..)| !have.iter().any(|h| h == id));
    missing
        .map(|&(id, name, gif)| {
            add_source(data, id.into(), name, Fit::Stretch, &Control::default(), |kept| fs::write(kept, gif))
        })
        .collect()
}

pub fn has_defaults(data: &Path) -> bool {
    data.join(DEFAULTS_ADDED).exists()
}

pub fn defaults_done(data: &Path) -> Result<(), String> {
    shared::write_atomic(&data.join(DEFAULTS_ADDED), b"")
}

fn add_source(
    data: &Path,
    id: String,
    name: &str,
    fit: Fit,
    ctl: &Control,
    store: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Parts, String> {
    let kept = source_file(data, &id);
    let result = (|| {
        fs::create_dir_all(data.join("sources")).map_err(|e| e.to_string())?;
        store(&kept).map_err(|e| format!("could not copy the file: {e}"))?;
        build_video(data, id.clone(), &kept, name, fit, ctl)
    })();
    let video = result.inspect_err(|_| {
        let _ = fs::remove_file(&kept);
    })?;
    let item = Item { id, name: name.into(), fit, video: Some(video.id.clone()), standby: None, boot: None };
    Ok(Parts { item, video: Some(video), standby: None, boot: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("th-lcd-lib-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn video(source: &str) -> Video {
        Video {
            id: new_id(),
            name: "v".into(),
            source_path: source.into(),
            frame_count: 1,
            fps: 10.0,
            rotation: 0,
            thumbnail: String::new(),
        }
    }

    fn boot(source: &str) -> BootAnim {
        BootAnim {
            id: new_id(),
            name: "b".into(),
            path: String::new(),
            source_gif: source.into(),
            frame_count: 40,
            fps: 10.0,
            rotation: 0,
            thumbnail: String::new(),
        }
    }

    #[test]
    fn an_old_library_is_converted_once() {
        let d = Dir::new();
        let (a, b) = (video("/a.gif"), video("/b.gif"));
        let (same, other) = (boot("/a.gif"), boot("/c.gif"));
        let idle = StandbyImage { id: new_id(), name: "s".into(), path: String::new(), thumbnail: String::new() };
        shared::save_videos(&d.0, &[a.clone(), b.clone()]).unwrap();
        shared::save_standby(&d.0, std::slice::from_ref(&idle)).unwrap();
        shared::save_boot(&d.0, &[same.clone(), other.clone()]).unwrap();

        let (lib, warnings) = Library::load(&d.0);
        assert!(warnings.is_empty(), "{warnings:?}");
        // The GIF used in two places is one item.
        assert_eq!(lib.items.len(), 4);
        assert_eq!(lib.by_rendition(&same.id), lib.by_rendition(&a.id));
        assert!(lib.items.iter().all(|it| it.fit == Fit::Stretch));
        lib.save(&d.0).unwrap();
        assert_eq!(Library::load(&d.0).0.items, lib.items);
        // The lists an older version reads are still complete.
        assert_eq!(shared::load_videos(&d.0).0.len(), 2);
        assert_eq!(shared::load_boot(&d.0).0.len(), 2);
    }

    #[test]
    fn items_follow_their_renditions() {
        let (v, b) = (video("/a.gif"), boot("/a.gif"));
        let mut lib = Library { videos: vec![v.clone()], boot: vec![b.clone()], ..Default::default() };
        lib.reconcile();
        lib.boot.clear();
        lib.reconcile();
        assert_eq!((lib.items.len(), lib.items[0].boot.as_ref()), (1, None));
        lib.videos.clear();
        lib.reconcile();
        assert!(lib.items.is_empty());
    }

    #[test]
    fn a_removal_can_be_undone() {
        let (a, b) = (video("/a.gif"), video("/b.gif"));
        let mut lib = Library { videos: vec![a.clone(), b], ..Default::default() };
        lib.reconcile();
        let before = lib.items.clone();
        let (index, parts) = lib.remove(&a.id).unwrap();
        assert_eq!((lib.items.len(), lib.videos.len()), (1, 1));
        lib.insert(index, parts);
        assert_eq!((lib.items, lib.videos.len()), (before, 2));
    }

    /// Runs the real importer, so it needs python3 with Pillow.
    #[test]
    fn renditions_are_made_on_demand() {
        let d = Dir::new();
        let src = d.0.join("wide.png");
        // Left half red, right half blue.
        image::RgbImage::from_fn(200, 100, |x, _| image::Rgb(if x < 100 { [255, 0, 0] } else { [0, 0, 255] }))
            .save(&src)
            .unwrap();
        let fit = Fit::Fill { x: 1.0, y: 0.5 };
        let mut lib = Library::default();
        lib.insert(0, add(&d.0, &src, "wide", fit, &Control::default()).unwrap());
        fs::remove_file(&src).unwrap(); // the library has its own copy
        let id = lib.items[0].id.clone();
        let is_blue = |path: &Path| {
            let img = image::open(path).unwrap().to_rgb8();
            [5, 240, 475].iter().all(|&x| matches!(img.get_pixel(x, 240).0, [r, _, b] if r < 40 && b > 200))
        };
        assert!(is_blue(&frame_file(&frames_dir(&d.0, &lib.videos[0].id), 1)));

        let (idle, sent) = lib.parts(&id).unwrap().make_standby(&d.0, 90).unwrap();
        assert!(is_blue(Path::new(&idle.path)) && is_blue(&sent) && sent != Path::new(&idle.path));
        lib.attach(&id, Rendition::Standby(idle));

        let first = lib.parts(&id).unwrap().make_boot(&d.0, 0).unwrap();
        lib.attach(&id, Rendition::Boot(first.clone()));
        // Another rotation: same entry, new file, and the old file goes.
        let second = lib.parts(&id).unwrap().make_boot(&d.0, 90).unwrap();
        assert!(Path::new(&first.path).is_file(), "kept until the new one is in the library");
        lib.attach(&id, Rendition::Boot(second.clone()));
        assert_eq!((second.id.as_str(), lib.boot.len(), lib.items.len()), (first.id.as_str(), 1, 1));
        assert!(!Path::new(&first.path).exists() && Path::new(&second.path).is_file());

        let (_, parts) = lib.remove(&id).unwrap();
        parts.delete_files(&d.0);
        for dir in ["frames", "standby", "boot", "sources"] {
            assert_eq!(fs::read_dir(d.0.join(dir)).unwrap().count(), 0, "{dir}");
        }
    }

    #[test]
    fn a_lost_source_is_rebuilt_from_the_frames() {
        let d = Dir::new();
        let src = d.0.join("a.png");
        image::RgbImage::from_pixel(50, 50, image::Rgb([0, 200, 0])).save(&src).unwrap();
        let parts = add(&d.0, &src, "a", Fit::Whole, &Control::default()).unwrap();
        fs::remove_file(&src).unwrap();
        fs::remove_file(source_file(&d.0, &parts.item.id)).unwrap();
        assert!(parts.make_standby(&d.0, 0).is_ok());
    }

    #[test]
    fn built_in_animations_are_valid() {
        let d = Dir::new();
        let have: Vec<String> = DEFAULTS[1..].iter().map(|(id, ..)| id.to_string()).collect();
        let made = add_defaults(&d.0, &have).unwrap();
        assert_eq!((made.len(), made[0].item.name.as_str()), (1, "Evening sea"));
        assert!(made[0].video.as_ref().unwrap().frame_count > 10);
        for (id, name, gif) in DEFAULTS {
            assert!(shared::is_valid_id(id) && gif.starts_with(b"GIF89a"), "{name}");
        }
        assert!(!has_defaults(&d.0));
        defaults_done(&d.0).unwrap();
        assert!(has_defaults(&d.0));
    }
}
