//! Reconstruct static desktop layers on the STA. Never sample a screen or window DC.

use rdi_core::{
    CaptureMode, CapturedFrame, DesktopBackend, DesktopCapture, DesktopError, MonitorInfo,
    OverlayRenderOptions, Point, Rect,
};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
    WICRect,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH,
    DWPOS_TILE, DesktopWallpaper, IDesktopWallpaper,
};
use windows::core::PCWSTR;

use crate::pidl::CoTaskMemWStr;

pub(crate) fn bounds(monitors: &[MonitorInfo]) -> Result<Rect, DesktopError> {
    monitors
        .iter()
        .map(|m| m.bounds)
        .reduce(|a, b| {
            Rect::new(
                a.left.min(b.left),
                a.top.min(b.top),
                a.right.max(b.right),
                a.bottom.max(b.bottom),
            )
        })
        .ok_or_else(|| DesktopError::BackendUnavailable("no desktop monitors".into()))
}

pub(crate) fn render(
    backend: &mut dyn DesktopBackend,
    mode: CaptureMode,
    monitor_id: Option<&str>,
    options: OverlayRenderOptions,
) -> Result<DesktopCapture, DesktopError> {
    let mut monitors = backend.list_monitors()?;
    let desktop = bounds(&monitors)?;
    if let Some(id) = monitor_id {
        monitors.retain(|m| m.id == id);
        if monitors.is_empty() {
            return Err(DesktopError::BackendUnavailable(format!(
                "unknown monitor id: {id:?}"
            )));
        }
    }
    let area = bounds(&monitors)?;
    let width = area.right.abs_diff(area.left);
    let height = area.bottom.abs_diff(area.top);
    let count = u64::from(width) * u64::from(height);
    if count == 0
        || count > 33_554_432
        || monitors.iter().any(|m| {
            !(1..=8192).contains(&m.bounds.width()) || !(1..=8192).contains(&m.bounds.height())
        })
    {
        return Err(DesktopError::BackendUnavailable(
            "capture requires at most 33554432 pixels and 8192 pixels per monitor axis".into(),
        ));
    }
    let mut pixels = if monitors.len() == 1 {
        Vec::new()
    } else {
        vec![0; count as usize * 4]
    };
    let wallpaper = (mode != CaptureMode::Icons)
        .then(Wallpaper::new)
        .transpose()?;
    let icons = (mode != CaptureMode::Wallpaper)
        .then(|| backend.list_icons())
        .transpose()?;
    for monitor in &monitors {
        let rect = monitor.bounds;
        let w = rect.width() as u32;
        let h = rect.height() as u32;
        let mut layer = if let Some(source) = &wallpaper {
            source.render(rect, desktop)?
        } else {
            Vec::new()
        };
        if let Some(icons) = &icons {
            let positions: Vec<_> = icons
                .iter()
                .filter(|i| rect.contains(i.position))
                .map(|i| {
                    (
                        i.id.clone(),
                        Point::new(i.position.x - rect.left, i.position.y - rect.top),
                    )
                })
                .collect();
            if positions.is_empty() {
                if mode == CaptureMode::Icons {
                    layer = vec![0; w as usize * h as usize * 4];
                }
            } else {
                let snapshot = backend.render_overlay_snapshot(
                    w,
                    h,
                    monitor.scale_factor,
                    &positions,
                    options,
                )?;
                if mode == CaptureMode::Icons {
                    layer = snapshot.pixels;
                } else {
                    over(&mut layer, &snapshot.pixels);
                }
            }
        }
        if monitors.len() == 1 {
            pixels = layer;
            break;
        }
        let stride = width as usize * 4;
        let start = (rect.top - area.top) as usize * stride + (rect.left - area.left) as usize * 4;
        for (row, source) in layer.chunks_exact(w as usize * 4).enumerate() {
            let offset = start + row * stride;
            pixels[offset..offset + source.len()].copy_from_slice(source);
        }
    }
    Ok(DesktopCapture {
        frame: CapturedFrame {
            width,
            height,
            seconds: 0.0,
            pixels,
        },
        monitors,
    })
}

/// Source-over for premultiplied BGRA, with an opaque background.
fn over(background: &mut [u8], foreground: &[u8]) {
    for (dst, src) in background
        .chunks_exact_mut(4)
        .zip(foreground.chunks_exact(4))
    {
        let inverse = 255 - u16::from(src[3]);
        for channel in 0..3 {
            let remaining = (u16::from(dst[channel]) * inverse + 127) / 255;
            dst[channel] = src[channel].saturating_add(remaining as u8);
        }
    }
}

struct Wallpaper {
    shell: IDesktopWallpaper,
    factory: IWICImagingFactory,
    position: DESKTOP_WALLPAPER_POSITION,
    color: [u8; 4],
}

fn wallpaper_error(error: windows::core::Error) -> DesktopError {
    DesktopError::BackendUnavailable(format!("cannot read Windows wallpaper: {error}"))
}

impl Wallpaper {
    fn new() -> Result<Self, DesktopError> {
        // SAFETY: the backend initialized this STA; both COM objects are local to this request.
        unsafe {
            let shell: IDesktopWallpaper =
                CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).map_err(wallpaper_error)?;
            let factory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(wallpaper_error)?;
            let position = shell.GetPosition().map_err(wallpaper_error)?;
            let [r, g, b, _] = shell
                .GetBackgroundColor()
                .map_err(wallpaper_error)?
                .0
                .to_le_bytes();
            Ok(Self {
                shell,
                factory,
                position,
                color: [b, g, r, 255],
            })
        }
    }

    fn path(&self, monitor: Rect) -> Result<Vec<u16>, DesktopError> {
        // GDI display names are not IDesktopWallpaper device paths. Match in physical pixels.
        // SAFETY: the STA owns the interface. Each Shell string stays alive through its last
        // use and is freed exactly once with CoTaskMemFree by the owning wrapper.
        unsafe {
            for i in 0..self
                .shell
                .GetMonitorDevicePathCount()
                .map_err(wallpaper_error)?
            {
                let raw = self
                    .shell
                    .GetMonitorDevicePathAt(i)
                    .map_err(wallpaper_error)?;
                let _owner = CoTaskMemWStr::from_raw(raw);
                let id = PCWSTR(raw.0);
                let r = self.shell.GetMonitorRECT(id).map_err(wallpaper_error)?;
                if monitor == Rect::new(r.left, r.top, r.right, r.bottom) {
                    let path = self.shell.GetWallpaper(id).map_err(wallpaper_error)?;
                    return Ok(CoTaskMemWStr::from_raw(path).to_vec());
                }
            }
        }
        Err(DesktopError::BackendUnavailable(
            "no wallpaper display matches the monitor bounds".into(),
        ))
    }

    fn render(&self, monitor: Rect, desktop: Rect) -> Result<Vec<u8>, DesktopError> {
        let mut path = self.path(monitor)?;
        let mut output = self
            .color
            .repeat(monitor.width() as usize * monitor.height() as usize);
        if path.is_empty() {
            return Ok(output); // Windows solid-color background
        }
        path.push(0);
        // SAFETY: path is NUL-terminated and WIC retains its own file stream on this STA.
        unsafe {
            let decoder = self
                .factory
                .CreateDecoderFromFilename(
                    PCWSTR(path.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(wallpaper_error)?;
            if decoder.GetFrameCount().map_err(wallpaper_error)? != 1 {
                return Err(DesktopError::BackendUnavailable(
                    "expected a single-frame wallpaper".into(),
                ));
            }
            let frame = decoder.GetFrame(0).map_err(wallpaper_error)?;
            paint_image(
                &mut output,
                &self.factory,
                &frame,
                self.position,
                monitor,
                desktop,
            )?;
        }
        Ok(output)
    }
}

fn paint_image(
    output: &mut [u8],
    factory: &IWICImagingFactory,
    frame: &IWICBitmapSource,
    position: DESKTOP_WALLPAPER_POSITION,
    monitor: Rect,
    desktop: Rect,
) -> Result<(), DesktopError> {
    // SAFETY: all WIC objects remain on the initialized STA. The clipped rectangle
    // lies inside the scaled bitmap; stride and buffer cover every row.
    unsafe {
        let (mut width, mut height) = (0, 0);
        frame
            .GetSize(&mut width, &mut height)
            .map_err(wallpaper_error)?;
        let image = placement(position, monitor, desktop, width, height)?;
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, frame)
            .map_err(wallpaper_error)?;
        let scaled = if (width, height) == (image.width() as u32, image.height() as u32) {
            source
        } else {
            let scaler = factory.CreateBitmapScaler().map_err(wallpaper_error)?;
            scaler
                .Initialize(
                    &source,
                    image.width() as u32,
                    image.height() as u32,
                    WICBitmapInterpolationModeFant,
                )
                .map_err(wallpaper_error)?;
            IWICBitmapSource::from(scaler)
        };
        let tile = position == DWPOS_TILE;
        let clip = if tile {
            image
        } else {
            Rect::new(
                image.left.max(monitor.left),
                image.top.max(monitor.top),
                image.right.min(monitor.right),
                image.bottom.min(monitor.bottom),
            )
        };
        let region = WICRect {
            X: clip.left - image.left,
            Y: clip.top - image.top,
            Width: clip.width(),
            Height: clip.height(),
        };
        let stride = clip.width() as usize * 4;
        let mut pixels = vec![0; stride * clip.height() as usize];
        scaled
            .CopyPixels(&region, stride as u32, &mut pixels)
            .map_err(wallpaper_error)?;
        paint(output, monitor, &pixels, clip, tile);
    }
    Ok(())
}

fn placement(
    mode: DESKTOP_WALLPAPER_POSITION,
    monitor: Rect,
    desktop: Rect,
    width: u32,
    height: u32,
) -> Result<Rect, DesktopError> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 67_108_864 {
        return Err(DesktopError::BackendUnavailable(
            "invalid or oversized wallpaper image".into(),
        ));
    }
    let area = if mode == DWPOS_SPAN { desktop } else { monitor };
    let sx = f64::from(area.width()) / f64::from(width);
    let sy = f64::from(area.height()) / f64::from(height);
    let scale = match mode {
        DWPOS_STRETCH => return Ok(area),
        DWPOS_TILE => return Ok(Rect::new(0, 0, width as i32, height as i32)),
        DWPOS_CENTER => 1.0,
        DWPOS_FIT => sx.min(sy),
        DWPOS_FILL | DWPOS_SPAN => sx.max(sy),
        _ => {
            return Err(DesktopError::BackendUnavailable(
                "unsupported wallpaper position".into(),
            ));
        }
    };
    let w = (f64::from(width) * scale).round().max(1.0);
    let h = (f64::from(height) * scale).round().max(1.0);
    if w > 65536.0 || h > 65536.0 {
        return Err(DesktopError::BackendUnavailable(
            "scaled wallpaper is too large".into(),
        ));
    }
    let (w, h) = (w as i32, h as i32);
    Ok(Rect::from_origin_size(
        area.left + (area.width() - w) / 2,
        area.top + (area.height() - h) / 2,
        w,
        h,
    ))
}

fn paint(output: &mut [u8], monitor: Rect, pixels: &[u8], clip: Rect, tile: bool) {
    let target = if tile { monitor } else { clip };
    for y in target.top..target.bottom {
        let row = (y - clip.top).rem_euclid(clip.height()) * clip.width();
        let mut x = target.left;
        while x < target.right {
            let col = (x - clip.left).rem_euclid(clip.width());
            let n = (clip.width() - col).min(target.right - x);
            let src = (row + col) as usize * 4;
            let dst = ((y - monitor.top) * monitor.width() + x - monitor.left) as usize * 4;
            let len = n as usize * 4;
            over(&mut output[dst..dst + len], &pixels[src..src + len]);
            x += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_icon_layer_preserves_virtual_extent_and_monitor_selection() {
        let mut backend = rdi_core::fake::FakeDesktop::new();
        let mut primary = backend.list_monitors().unwrap().remove(0);
        primary.bounds = Rect::new(0, 0, 4, 3);
        let mut left = primary.clone();
        left.id = "left".into();
        left.is_primary = false;
        left.scale_factor = 2.0;
        left.bounds = Rect::new(-3, -1, 0, 1);
        backend.set_monitors(vec![primary, left.clone()]);
        let all = render(&mut backend, CaptureMode::Icons, None, Default::default()).unwrap();
        assert_eq!((all.frame.width, all.frame.height), (7, 4));
        assert_eq!(all.frame.pixels, vec![0; 7 * 4 * 4]);
        let single = render(
            &mut backend,
            CaptureMode::Icons,
            Some("left"),
            Default::default(),
        )
        .unwrap();
        assert_eq!(single.monitors, [left]);
        assert_eq!(single.frame.pixels, vec![0; 3 * 2 * 4]);
    }

    #[test]
    fn wic_background_placement_and_span_crop() {
        let mut com = crate::com::ComContext::new();
        com.ensure_co_initialized().unwrap();
        let red = [0, 0, 255, 255];
        let blue = [255, 0, 0, 255];
        let black = [0, 0, 0, 255];
        let data = [red, blue].concat();
        // SAFETY: this thread owns an STA and data holds exactly one row of two BGRA pixels.
        let (factory, image) = unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let image = factory
                .CreateBitmapFromMemory(2, 1, &GUID_WICPixelFormat32bppPBGRA, 8, &data)
                .unwrap();
            (factory, image)
        };
        let screen = Rect::new(-4, 0, 0, 4);
        let desktop = Rect::new(-4, 0, 4, 4);
        let draw = |position, area| {
            let mut buffer = black.repeat(16);
            paint_image(&mut buffer, &factory, &image, position, area, desktop).unwrap();
            buffer
        };
        let center = draw(DWPOS_CENTER, screen);
        assert_eq!(&center[20..28], &data);
        assert_eq!(&center[..20], black.repeat(5));
        assert_eq!(draw(DWPOS_TILE, screen), data.repeat(8));
        let fit = draw(DWPOS_FIT, screen);
        assert_eq!(&fit[..16], black.repeat(4));
        assert_eq!(&fit[16..20], &red);
        let stretch = draw(DWPOS_STRETCH, screen);
        assert_eq!(&stretch[..4], &red);
        assert_eq!(&stretch[60..], &blue);
        let fill = draw(DWPOS_FILL, screen);
        let left = draw(DWPOS_SPAN, screen);
        let right = draw(DWPOS_SPAN, Rect::new(0, 0, 4, 4));
        assert_ne!(left, right);
        assert_eq!(&fill[..8], &left[8..16]);
        assert_eq!(&fill[8..16], &right[..8]);
    }

    #[test]
    fn tile_phase_and_premultiplied_alpha_at_negative_origin() {
        let mut dest = [100, 20, 0, 255].repeat(3);
        paint(
            &mut dest,
            Rect::new(-3, 0, 0, 1),
            &[0, 0, 128, 128, 0, 0, 0, 0],
            Rect::new(0, 0, 2, 1),
            true,
        );
        assert_eq!(dest, [100, 20, 0, 255, 50, 10, 128, 255, 100, 20, 0, 255]);
    }
}
