//! GIF / image import via python3 + Pillow.
//!
//! The scripts are fixed strings; file paths and numbers are passed as argv,
//! never spliced into the source. GIFs are decoded one frame at a time so a
//! long animation never has to fit in memory.

use crate::shared::{
    self, BOOT_FRAMES, BOOT_FRAME_BUDGET, MAX_STANDBY_BYTES, MAX_STREAM_FRAMES, MIN_BOOT_TIMING_MS,
    STREAM_FRAME_BUDGET, STREAM_MIN_FRAME_MS,
};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// How a picture that is not square becomes the square LCD image.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum Fit {
    /// Distort it (what versions before the shared library did).
    #[default]
    Stretch,
    /// Show all of it, with black bars.
    Whole,
    /// Fill the square and cut off the rest; 0 keeps the left/top, 1 the right/bottom.
    Fill { x: f32, y: f32 },
}

impl Fit {
    /// As the scripts take it (always the last argument).
    fn arg(self) -> String {
        match self {
            Fit::Stretch => "stretch".into(),
            Fit::Whole => "whole".into(),
            Fit::Fill { x, y } => format!("{}:{}", x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)),
        }
    }
}

/// Put before every script that makes LCD images: `fit(image)`.
const FIT_SCRIPT: &str = r#"
def fit(im):
    import sys
    from PIL import Image, ImageOps
    im = ImageOps.exif_transpose(im)  # phone photos store their orientation as a tag
    mode, size = sys.argv[-1], (480, 480)
    if mode == 'stretch':
        return im.resize(size, Image.LANCZOS)
    if mode == 'whole':
        return ImageOps.pad(im, size, Image.LANCZOS, color=(0, 0, 0))
    x, y = mode.split(':')
    return ImageOps.fit(im, size, Image.LANCZOS, centering=(float(x), float(y)))
"#;

/// argv: src dest  →  stdout: {"n": int}. First frame, for the crop dialog.
const PEEK_SCRIPT: &str = r#"
import json, sys
from PIL import Image, ImageOps
img = Image.open(sys.argv[1])
n = getattr(img, 'n_frames', 1)
img.seek(0)
img = ImageOps.exif_transpose(img).convert('RGB')
img.thumbnail((640, 640), Image.LANCZOS)
img.save(sys.argv[2], 'PNG')
print(json.dumps({"n": n}))
"#;

/// argv: frames_dir count fps dest. Frames are f00001.jpg …
const TO_GIF_SCRIPT: &str = r#"
import os, sys
from PIL import Image
src, n, fps, dest = sys.argv[1], int(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
frames = [Image.open(os.path.join(src, f'f{i:05}.jpg')).convert('RGB') for i in range(1, n + 1)]
tmp = dest + '.tmp'
frames[0].save(tmp, 'GIF', save_all=True, append_images=frames[1:], duration=round(1000 / fps), loop=0)
os.replace(tmp, dest)
"#;

/// argv: src out_dir max_frames budget min_ms fit  →  stdout: {"n": int, "fps": float}
///
/// Quality: as high as fits in 16 KB, but never below 25 unless the frame would
/// exceed `budget`.
const VIDEO_SCRIPT: &str = r#"
import bisect, io, json, os, sys
from PIL import Image
src, out, max_frames, budget, min_ms = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5])
os.makedirs(out, exist_ok=True)
img = Image.open(src)
# Real playback speed: sample the animation at a constant rate, no faster than
# one frame per min_ms, over its whole length.
total = getattr(img, 'n_frames', 1)
ends, duration = [], 0
for i in range(total):
    img.seek(i)
    duration += img.info.get('duration') or 50
    ends.append(duration)
shortest = min(b - a for a, b in zip([0] + ends, ends))
n = min(max(duration // min(max(shortest, min_ms), 1000), 1), max_frames)
uses = {}
for k in range(n):
    i = bisect.bisect_right(ends, k * duration // n)
    uses[i] = uses.get(i, 0) + 1
written = 0
for i in sorted(uses):
    img.seek(i)
    frame = fit(img.convert('RGB'))
    q = 75
    while True:
        b = io.BytesIO()
        frame.save(b, 'JPEG', quality=q, subsampling='4:4:4', dpi=(96, 96))
        size = len(b.getvalue())
        if size <= 16384 or (q <= 25 and size <= budget) or q <= 5:
            break
        q -= 5
    for _ in range(uses[i]):
        written += 1
        with open(os.path.join(out, f'f{written:05}.jpg'), 'wb') as f:
            f.write(b.getvalue())
    print(f'progress {written * 100 // n}', flush=True)
fps = 1000.0 * n / duration
print(json.dumps({"n": written, "fps": fps}))
"#;

/// argv: src dest budget rotation fit  — first frame, 480×480, rotated clockwise,
/// 4:4:4, written atomically.
const STANDBY_SCRIPT: &str = r#"
import io, os, sys
from PIL import Image, ImageOps
src, dest, budget, rotation = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
img = Image.open(src)
img.seek(0)
img = fit(img.convert('RGB'))
if rotation:
    img = img.rotate(-rotation, expand=False)
q = 85
while True:
    b = io.BytesIO()
    img.save(b, 'JPEG', quality=q, subsampling='4:4:4', dpi=(96, 96))
    if len(b.getvalue()) <= budget:
        break
    if q <= 20:
        sys.exit(f'image is too detailed: {len(b.getvalue())} bytes at quality 20 exceeds {budget}')
    q -= 5
tmp = dest + '.tmp'
with open(tmp, 'wb') as f:
    f.write(b.getvalue())
os.replace(tmp, dest)
"#;

/// argv: src tmp_dir rotation frames budget min_ms fit  →  {"n": int, "fps": float}
/// Frames are f00000.jpg … (0-based), 4:2:0, padded to `frames` by repeating the last.
/// Never slower than 5 fps (the slowest rate seen working), so a GIF longer than
/// 8 s is shown whole but speeded up.
const BOOT_SCRIPT: &str = r#"
import bisect, io, json, os, shutil, sys
from PIL import Image
src, tmp = sys.argv[1], sys.argv[2]
rotation, target, budget, min_ms = int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]), int(sys.argv[6])
max_frames = target
os.makedirs(tmp, exist_ok=True)
img = Image.open(src)
# Real playback speed: sample the animation at a constant rate, no faster than
# one frame per min_ms, over its whole length.
total = getattr(img, 'n_frames', 1)
ends, duration = [], 0
for i in range(total):
    img.seek(i)
    duration += img.info.get('duration') or 50
    ends.append(duration)
shortest = min(b - a for a, b in zip([0] + ends, ends))
n = min(max(duration // min(max(shortest, min_ms), 1000), 1), max_frames)
uses = {}
for k in range(n):
    i = bisect.bisect_right(ends, k * duration // n)
    uses[i] = uses.get(i, 0) + 1
written = 0
for i in sorted(uses):
    img.seek(i)
    r = fit(img.convert('RGB'))
    if rotation:
        r = r.rotate(-rotation, expand=False)
    q = 75
    while True:
        b = io.BytesIO()
        r.save(b, 'JPEG', quality=q, subsampling=2, dpi=(96, 96))
        if len(b.getvalue()) <= budget:
            break
        if q <= 20:
            sys.exit(f'frame {i} is too detailed: {len(b.getvalue())} bytes at quality 20 exceeds {budget}')
        q -= 5
    for _ in range(uses[i]):
        with open(os.path.join(tmp, f'f{written:05}.jpg'), 'wb') as f:
            f.write(b.getvalue())
        written += 1
    print(f'progress {written * 100 // n}', flush=True)
last = os.path.join(tmp, f'f{written - 1:05}.jpg')
while written < target:
    shutil.copyfile(last, os.path.join(tmp, f'f{written:05}.jpg'))
    written += 1
fps = max(1000.0 * n / duration, 5.0)
print(json.dumps({"n": written, "fps": fps}))
"#;

/// An import that takes longer than this is stopped.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
pub const CANCELLED: &str = "cancelled";

/// Lets another thread follow and cancel a running import.
#[derive(Default)]
pub struct Control {
    percent: AtomicU8,
    cancel: AtomicBool,
}

impl Control {
    /// Share of frames converted so far, 0..=100.
    pub fn percent(&self) -> u8 {
        self.percent.load(Ordering::Relaxed)
    }

    /// Stop the import; it then fails with `CANCELLED`.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Run a script and return the last line it prints. `progress N` lines update `ctl`.
fn run_python(script: &str, args: &[&OsStr], ctl: &Control, timeout: Duration) -> Result<String, String> {
    let mut child = Command::new("python3")
        .arg("-c")
        .arg(script)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run python3: {e}"))?;
    let (stdout, mut stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let started = Instant::now();
    let (status, last, stderr) = std::thread::scope(|s| {
        let out = s.spawn(move || {
            let mut last = String::new();
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                match line.strip_prefix("progress ").and_then(|p| p.parse().ok()) {
                    Some(p) => ctl.percent.store(p, Ordering::Relaxed),
                    None => last = line,
                }
            }
            last
        });
        let err = s.spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });
        let status = loop {
            let stop = if ctl.cancelled() {
                Some(CANCELLED.to_string())
            } else if started.elapsed() > timeout {
                Some(format!("stopped after {} minutes; try a smaller file", timeout.as_secs() / 60))
            } else {
                None
            };
            if let Some(reason) = stop {
                let _ = child.kill();
                let _ = child.wait();
                break Err(reason);
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(30)),
                Err(e) => break Err(e.to_string()),
            }
        };
        (status, out.join().unwrap_or_default(), err.join().unwrap_or_default())
    });
    if status?.success() {
        return Ok(last.trim().to_string());
    }
    if stderr.contains("No module named 'PIL'") {
        return Err("Python Pillow is not installed (python3-pillow / python-pillow)".into());
    }
    // A traceback's last line carries the actual error.
    Err(stderr.trim().lines().last().unwrap_or("python3 failed").to_string())
}

fn with_fit(script: &str) -> String {
    format!("{FIT_SCRIPT}{script}")
}

/// First frame of a GIF or picture (at most 640 px wide or high) and its frame count.
pub fn peek(src: &Path) -> Result<(image::RgbImage, usize), String> {
    let tmp = std::env::temp_dir().join(format!("th-lcd-peek-{}.png", uuid::Uuid::new_v4()));
    let out = run_python(PEEK_SCRIPT, &[src.as_os_str(), tmp.as_os_str()], &Control::default(), IMPORT_TIMEOUT);
    let png = fs::read(&tmp);
    let _ = fs::remove_file(&tmp);
    let (n, _) = parse_n_fps(&out?)?;
    let img = image::load_from_memory(&png.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok((img.to_rgb8(), n))
}

/// Rebuild a GIF at `dest` from extracted streaming frames.
pub fn gif_from_frames(dir: &Path, count: usize, fps: f32, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (count, fps) = (count.to_string(), shared::sanitize_fps(fps).unwrap_or(15.0).to_string());
    let args = [dir.as_os_str(), OsStr::new(&count), OsStr::new(&fps), dest.as_os_str()];
    run_python(TO_GIF_SCRIPT, &args, &Control::default(), IMPORT_TIMEOUT).map(drop)
}

fn parse_n_fps(stdout: &str) -> Result<(usize, f32), String> {
    let v: serde_json::Value = serde_json::from_str(stdout).map_err(|e| format!("unexpected importer output: {e}"))?;
    let n = v["n"].as_u64().ok_or("importer reported no frame count")? as usize;
    let fps = v["fps"].as_f64().unwrap_or(15.0) as f32;
    Ok((n, fps))
}

/// Removes a directory when dropped (temp frame directories on every exit path).
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Extract up to `MAX_STREAM_FRAMES` streaming frames from a GIF into
/// `out_dir`. On failure `out_dir` is removed.
pub fn import_video(src: &Path, out_dir: &Path, fit: Fit, ctl: &Control) -> Result<(usize, f32), String> {
    let result = run_python(
        &with_fit(VIDEO_SCRIPT),
        &[
            src.as_os_str(),
            out_dir.as_os_str(),
            OsStr::new(&MAX_STREAM_FRAMES.to_string()),
            OsStr::new(&STREAM_FRAME_BUDGET.to_string()),
            OsStr::new(&STREAM_MIN_FRAME_MS.to_string()),
            OsStr::new(&fit.arg()),
        ],
        ctl,
        IMPORT_TIMEOUT,
    )
    .and_then(|s| parse_n_fps(&s))
    .and_then(|(n, fps)| if n == 0 { Err("GIF has no frames".into()) } else { Ok((n, fps)) });
    if result.is_err() {
        let _ = fs::remove_dir_all(out_dir);
    }
    result
}

/// Convert any image (first frame) to a 480×480 standby JPEG at `dest`,
/// rotated clockwise by `rotation` degrees (0 when importing into the library).
pub fn import_standby(src: &Path, dest: &Path, rotation: i32, fit: Fit, ctl: &Control) -> Result<(), String> {
    let budget = MAX_STANDBY_BYTES.to_string();
    let rotation = shared::normalize_rotation(rotation).to_string();
    let fit = fit.arg();
    let args = [src.as_os_str(), dest.as_os_str(), OsStr::new(&budget), OsStr::new(&rotation), OsStr::new(&fit)];
    run_python(&with_fit(STANDBY_SCRIPT), &args, ctl, IMPORT_TIMEOUT)?;
    let data = fs::read(dest).map_err(|e| e.to_string())?;
    shared::validate_standby_jpeg(&data).inspect_err(|_| {
        let _ = fs::remove_file(dest);
    })
}

/// Build a validated boot container from a GIF and write it atomically to
/// `out_path`. Returns (frames, fps, base64 thumbnail of the first frame).
pub fn build_boot_from_gif(
    src: &Path,
    rotation: i32,
    out_path: &Path,
    fit: Fit,
    ctl: &Control,
) -> Result<(usize, f32, String), String> {
    let mut tmp_name = out_path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".frames");
    let tmp = TempDir(out_path.with_file_name(tmp_name));
    let _ = fs::remove_dir_all(&tmp.0);

    let stdout = run_python(
        &with_fit(BOOT_SCRIPT),
        &[
            src.as_os_str(),
            tmp.0.as_os_str(),
            OsStr::new(&rotation.rem_euclid(360).to_string()),
            OsStr::new(&BOOT_FRAMES.to_string()),
            OsStr::new(&BOOT_FRAME_BUDGET.to_string()),
            OsStr::new(&MIN_BOOT_TIMING_MS.to_string()),
            OsStr::new(&fit.arg()),
        ],
        ctl,
        IMPORT_TIMEOUT,
    )?;
    let (n, fps) = parse_n_fps(&stdout)?;

    let frames = (0..n)
        .map(|i| fs::read(tmp.0.join(format!("f{i:05}.jpg"))).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let container = shared::build_boot_container(&frames, fps)?;
    shared::validate_boot_container(&container)?;
    shared::write_atomic(out_path, &container)?;
    // The container holds rotated frames; show the thumbnail upright.
    let thumb = frames.first().map(|f| shared::thumbnail_upright(f, rotation)).unwrap_or_default();
    Ok((n, fps, thumb))
}

#[cfg(test)]
mod tests {
    //! These run the real scripts, so they need python3 with Pillow.
    use super::*;

    fn temp() -> TempDir {
        let dir = std::env::temp_dir().join(format!("th-lcd-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        TempDir(dir)
    }

    /// Runs Python that writes the image at argv[1].
    fn make(path: &Path, script: &str) {
        run_python(script, &[path.as_os_str()], &Control::default(), IMPORT_TIMEOUT).unwrap();
    }

    /// A GIF with the given frame durations (ms); frame i is a grey of value i * 255 / (n - 1).
    fn gif(path: &Path, durations: &str) {
        make(
            path,
            &format!(
                "import sys\nfrom PIL import Image\nd = {durations}\n\
                 f = [Image.new('L', (32, 32), i * 255 // max(len(d) - 1, 1)) for i in range(len(d))]\n\
                 f[0].save(sys.argv[1], save_all=True, append_images=f[1:], duration=d)"
            ),
        );
    }

    fn grey(jpeg: &[u8]) -> u8 {
        image::load_from_memory(jpeg).unwrap().to_luma8().get_pixel(240, 240).0[0]
    }

    /// (frames, seconds played, grey of first and last frame)
    fn stream(durations: &str) -> (usize, f32, u8, u8) {
        let dir = temp();
        let (src, out) = (dir.0.join("a.gif"), dir.0.join("out"));
        gif(&src, durations);
        let ctl = Control::default();
        let (n, fps) = import_video(&src, &out, Fit::Stretch, &ctl).unwrap();
        assert_eq!(ctl.percent(), 100);
        assert_eq!(fs::read_dir(&out).unwrap().count(), n);
        let frame = |i| grey(&fs::read(shared::frame_file(&out, i)).unwrap());
        (n, n as f32 / fps, frame(1), frame(n))
    }

    #[test]
    fn gifs_keep_their_speed_and_ending() {
        // (durations, expected frames, expected seconds)
        for (d, frames, secs) in [
            ("[50] * 50", 50, 2.5),
            ("[50] * 119", 119, 5.95),
            ("[100] * 20", 20, 2.0),
            ("[20] * 100", 40, 2.0),         // 50 fps source: fewer frames, same speed
            ("[1000] + [50] * 20", 40, 2.0), // a long hold stays long
            ("[3000] * 2", 6, 6.0),          // slideshow slower than 1 fps
        ] {
            let (n, played, first, last) = stream(d);
            assert_eq!(n, frames, "{d}");
            assert!((played - secs).abs() < 0.01, "{d}: {played} s");
            assert!(first < 5 && last > 245, "{d}: {first}..{last}");
        }
    }

    #[test]
    fn very_long_gif_is_sampled_over_its_whole_length() {
        let (n, played, first, last) = stream("[50] * (600 + 300)");
        assert_eq!(n, MAX_STREAM_FRAMES);
        assert!((played - 45.0).abs() < 0.01, "{played} s");
        assert!(first < 5 && last > 245, "{first}..{last}");
    }

    #[test]
    fn boot_animation_keeps_its_speed_and_ending() {
        let dir = temp();
        let (src, out) = (dir.0.join("a.gif"), dir.0.join("a.bootanim"));
        gif(&src, "[50] * 79");
        let (n, fps, thumb) = build_boot_from_gif(&src, 90, &out, Fit::Stretch, &Control::default()).unwrap();
        assert_eq!(n, BOOT_FRAMES);
        assert!((n as f32 / fps - 3.95).abs() < 0.01, "{fps} fps");
        assert!(!thumb.is_empty());
        let c = fs::read(&out).unwrap();
        shared::validate_boot_container(&c).unwrap();
        assert!(grey(&c[c.windows(3).rposition(|w| w == [0xFF, 0xD8, 0xFF]).unwrap()..]) > 240);
    }

    #[test]
    fn photo_orientation_tag_is_applied() {
        let dir = temp();
        let (src, out) = (dir.0.join("a.jpg"), dir.0.join("b.jpg"));
        // Left half white, tagged "rotate 90° clockwise to view": the top must be white.
        make(
            &src,
            "import sys\nfrom PIL import Image\ni = Image.new('L', (400, 200))\ni.paste(255, (0, 0, 200, 200))\n\
             e = Image.Exif()\ne[274] = 6\ni.save(sys.argv[1], exif=e)",
        );
        import_standby(&src, &out, 0, Fit::Stretch, &Control::default()).unwrap();
        let img = image::open(&out).unwrap().to_luma8();
        assert!(img.get_pixel(240, 60).0[0] > 240 && img.get_pixel(240, 420).0[0] < 15);
    }

    #[test]
    fn scripts_can_be_cancelled_and_time_out() {
        let sleep = "import time; time.sleep(30)";
        let t = Instant::now();
        let ctl = Control::default();
        assert!(run_python(sleep, &[], &ctl, Duration::from_millis(50)).unwrap_err().contains("stopped after"));
        ctl.cancel();
        assert_eq!(run_python(sleep, &[], &ctl, IMPORT_TIMEOUT).unwrap_err(), CANCELLED);
        assert!(t.elapsed() < Duration::from_secs(10));
    }
}
