# Animation Streaming

Real-time GIF streaming to the LCD display using USB interrupt transfers.

---

## How it works

1. **Import**: A GIF is selected via the file picker. Python/Pillow extracts up to 600 frames, resizes each to 480×480, and encodes them as JPEG files in `~/.local/share/th-linux-lcd/frames/<uuid>/`.
2. **Play**: The GUI sends a `Play` command to the daemon with the frames directory, frame count, and FPS.
3. **Streaming loop**: The USB thread loads all frames into memory and sends them one by one on a wall-clock schedule.
4. **Stop**: The GUI sends a `Stop` command; the daemon clears the frame buffer.

---

## JPEG requirements

Each frame must be:

| Property | Value |
|---------|-------|
| Dimensions | 480×480 px |
| Chroma subsampling | **4:4:4** (YCbCr — any other value corrupts the lower half of the display) |
| JFIF version | 1.1 |
| DPI | 96×96 |
| Max size | ~16 KB (quality starts at 75, stepped down until it fits). Below quality 25 the limit is 20 KB |

The extraction script uses Pillow:

```python
frame.resize((480, 480), Image.LANCZOS)
frame.save(buf, 'JPEG', quality=q, subsampling=0, dpi=(96, 96))
```

`subsampling=0` is Pillow's constant for 4:4:4.

---

## USB protocol

Animation uses **Interface 1**:

| Endpoint | Direction | Size | Purpose |
|---------|-----------|------|---------|
| `0x03` | OUT | 1024 B | Frame data packets |
| `0x84` | IN | 16 B | Drain after each frame (required — device locks up otherwise) |

### Packet format

Each JPEG is split into 1020-byte chunks and wrapped in 1024-byte packets:

```
Byte 0:  0x08                     — command byte
Byte 1:  total_packets (first)    — or seq (1-based mod 0x15) for subsequent
Byte 2:  0x00
Byte 3:  0x80 (first) / 0x00 (subsequent)
Byte 4…: JPEG data (up to 1020 bytes)
```

After all packets for a single frame are sent, read 16 bytes from EP `0x84` with a 1 ms timeout. This drain is mandatory.

### Timing

The daemon schedules frames using `Instant::now()`:

```rust
usb::send_frame(dev, &frames[idx])?;
next += period;                      // drift-free pacing
if next < now { next = now + period } // fell behind: skip, don't burst
```

Between frames the USB thread blocks on its command channel with a timeout equal to the time until the next frame, so commands are handled immediately and an idle daemon does not wake up needlessly. FPS is clamped to 1–30 by the daemon.

---

## Frame extraction pipeline

```
GIF file
  └─ Pillow: seek each frame, convert RGB
       └─ resize 480×480 (LANCZOS)
            └─ JPEG encode (quality 75 or lower, subsampling=0, dpi=96)
                 └─ save f00001.jpg … f00600.jpg
```

Frames are sampled by time, so the animation keeps its real speed and its whole length:

```python
step = clamp(shortest_frame_ms, 50, 1000)          # never faster than 20 fps
n    = min(max(total_ms // step, 1), 600)
frame k shows the GIF at time k * total_ms // n
fps  = 1000.0 * n / total_ms
```

A GIF with uniform frames of 50 ms or more is kept frame by frame. Faster ones lose frames, and a frame with a long hold is repeated. Above 30 s the 600 frames are spread over the whole GIF, so it plays at a lower frame rate. Frames are decoded one at a time (`img.seek(i)`), so long GIFs never have to fit in memory.

The script prints `progress N` lines. An import can be cancelled and stops by itself after 10 minutes.

---

## Rotation

Rotation is one global setting (`settings.json`, `rotation`: 0/90/180/270 clockwise) that describes how the cooler is mounted. It applies to everything sent to the LCD.

For streaming, `Play` carries the original frames plus the rotation. The daemon prepares each frame once with `overlay::compose`: decode, draw the stats overlay upright, rotate the whole frame, re-encode as a 4:4:4 JPEG. The result is cached until the rotation or the overlay text changes, so the stats always turn together with the picture. Changing the rotation in the GUI re-sends the running animation immediately.

(Older versions kept a pre-rotated copy per video in `frames/<uuid>-rotated/`. The GUI deletes those on start.)
