# Scenes, Canvases and Captured Frames

Off-screen rendering uses real icon artwork without moving or hiding desktop
icons. It creates no overlay window. This is useful for thumbnails, exported
animations, deterministic shader tests and previews in another application.

(desktop-layers)=
## Desktop layers

`capture_desktop` reconstructs a still image from Windows settings and Shell
artwork. It does not hide icons, move them, minimize windows or read screen
pixels. The taskbar, cursor and open applications never appear. Use it only
when it is appropriate to share the wallpaper, icon thumbnails and labels.

| Python mode | Rust `CaptureMode` | Result |
| --- | --- | --- |
| `rdi.CaptureMode.Icons` | `Icons` | Current icon positions on transparency |
| `rdi.CaptureMode.Wallpaper` | `Wallpaper` | Windows background only, without enumerating icons |
| `rdi.CaptureMode.Desktop` (default) | `Desktop` | Icons over the background |

Python also accepts the string values `"icons"`, `"wallpaper"` and `"desktop"`.
It returns a `CapturedFrame`. Install Pillow separately to save PNGs:

```python
import rusty_desktop_icons as rdi
from PIL import Image

controller = rdi.DesktopController()
monitor = next(m for m in controller.list_monitors() if m.is_primary)
frame = controller.capture_desktop(rdi.CaptureMode.Icons, monitor_id=monitor.id, draw_labels=False)
image = Image.frombytes("RGBa", (frame.width, frame.height), frame.pixels, "raw", "BGRa")
image.convert("RGBA").save("icons.png")
```

`draw_labels`, `draw_shortcut_overlay` and `draw_shield_overlay` default to
true. Rust accepts the same choices in `OverlayRenderOptions` and returns
`DesktopCapture` with `frame` and `monitors`:

```rust
use rdi_core::{CaptureMode, DesktopController, DesktopError, OverlayRenderOptions};

fn capture(controller: &DesktopController) -> Result<rdi_core::DesktopCapture, DesktopError> {
    controller.capture_desktop(CaptureMode::Desktop, None, OverlayRenderOptions::default())
}
```

Omit `monitor_id` to include all displays at native resolution. The minimum
`left` and `top` among the captured monitor bounds give the frame origin in
virtual-screen pixels. Gaps are transparent. Each monitor renders its own
icons at its DPI, clipped at its edges. A still has `seconds == 0.0`;
Python's `frame.monitors` is empty for timeline and scene frames. The limit
is 33,554,432 output pixels and 8192 pixels per individual monitor axis.

This is not an exact Explorer screenshot. Windows supplies the configured
image or solid color. Center, Tile, Stretch, Fit, Fill and Span are supported;
Span uses the whole desktop even when capturing one display. Unreadable
images fail rather than falling back to a screen grab. Third-party live
wallpapers, transitions, selection and hover effects are not reproduced.
The icon layer uses enumerated icons, not Explorer's transient visibility.
Capture raises `AnimationBusy` while the controller is reserved. Use
[timeline capture](timelines.md) for an in-progress animation.

## Canvas and Scene

`Canvas` declares output width/height in pixels, DPI scale and baseline icon
size in DIPs. It is independent of physical monitor dimensions. Each dimension
is 1..8192, total area is at most 33,554,432 pixels, DPI scale is 0.5..4, and
icon size is 16..256. Valid dimensions can still exceed practical GPU/memory
budgets once artwork and intermediate render targets are included.

Rust's `Scene` contains a canvas, `SceneIcon` values (explicit origin plus
animation spec) and `OverlayRenderOptions`. Python supplies the same inputs as
`prepare_scene(canvas, specs, positions, options=...)`. IDs must identify current
desktop artwork and be unique; custom coordinates do not create new icon IDs.

## RenderSession

Preparation reads artwork and builds reusable GPU resources on the worker.
`render_at(seconds)` accepts exact finite seconds from zero through
`session.duration`, with no sleeping or wall-clock pacing. Rendering a later
frame and then an earlier frame evaluates the earlier state deterministically.
The scene duration is the longest icon duration.

A render session reserves its controller: reads remain available, but competing
writes and sessions do not. Close it explicitly, use Python's context manager,
or let Rust Drop request release. Resources are not shared by moving the native
renderer to a different thread; only owned output pixels should cross workers.

## CapturedFrame and Pixel Conversion

`CapturedFrame` owns width, height, timestamp and tightly packed **premultiplied
BGRA8** bytes. Python additionally exposes `stride` and `pixel_format`.
The stride is width times four. Alpha multiplies the color channels; simply
swapping BGRA to RGBA does not produce straight-alpha PNG pixels.

When using Pillow, decode with raw mode `BGRa` (premultiplied BGRA) into RGBA,
which performs the unpremultiplication. Transparent pixels must remain
transparent; composite onto a background before converting to RGB. The native
library returns raw pixels, not PNG/APNG/GIF files. Encoding is application work.

`SnapshotFrame` and `SnapshotIconGeometry` in Rust, or the diagnostic dictionary
from Python `render_overlay_snapshot`, add per-icon rectangles for comparing
layout/artwork geometry. They are diagnostic snapshots, not live playback.

## Put It to Work

- [Python off-screen example](../python/examples/showcases.md)
- [Rust off-screen example](../rust/examples/render-frame.md)
- [Native-generated showcase assets](showcases.md)
- [Timeline capture](timelines.md)