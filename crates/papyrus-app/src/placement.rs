use super::*;
use std::io::Write;

fn location() -> std::io::Result<PathBuf> {
    Ok(StoragePaths::resolve()?.local_dir.join("window-placement"))
}

pub(super) fn clear() {
    if let Err(err) = location().and_then(std::fs::remove_file)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("Clear window placement: {err}");
    }
}

pub(super) fn record(window: &Window) {
    // Another window may have disabled persistence since this one opened.
    let result = StoragePaths::resolve().and_then(|paths| {
        let path = paths.local_dir.join("window-placement");
        if !SettingsStore::new(paths).load()?.settings.remember_window {
            return Ok(());
        }
        let (b, maximized) = match window.window_bounds() {
            WindowBounds::Maximized(b) => (b, true),
            WindowBounds::Windowed(b) | WindowBounds::Fullscreen(b) => (b, false),
        };
        let [x, y, w, h] = [b.origin.x, b.origin.y, b.size.width, b.size.height]
            .map(|v| f32::from(v).round() as i32);
        std::fs::create_dir_all(path.parent().expect("local directory"))?;
        papyrus_platform::atomic_write(
            &path,
            path.exists(),
            |out| write!(out, "{x} {y} {w} {h} {maximized}"),
            || Ok(()),
        )
    });
    if let Err(err) = result {
        log::warn!("Save window placement: {err}");
    }
}

fn parse(text: &str) -> Option<(Bounds<gpui::Pixels>, bool)> {
    let mut parts = text.split_whitespace();
    let [x, y, w, h] = [(); 4].map(|_| parts.next()?.parse::<i32>().ok());
    let (w, h) = (w?, h?);
    let maximized = parts.next()?.parse().ok()?;
    if parts.next().is_some() || w < 320 || h < 200 {
        return None;
    }
    Some((
        Bounds::new(
            gpui::point(px(x? as f32), px(y? as f32)),
            size(px(w as f32), px(h as f32)),
        ),
        maximized,
    ))
}

fn fit(mut b: Bounds<gpui::Pixels>, area: Bounds<gpui::Pixels>) -> Bounds<gpui::Pixels> {
    b.size.width = b.size.width.min(area.size.width);
    b.size.height = b.size.height.min(area.size.height);
    b.origin.x = b.origin.x.clamp(area.left(), area.right() - b.size.width);
    b.origin.y = b.origin.y.clamp(area.top(), area.bottom() - b.size.height);
    b
}

pub(super) fn startup(enabled: bool, cx: &App) -> WindowBounds {
    if enabled
        && let Some((b, maximized)) = location()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| parse(&text))
    {
        let area = cx
            .displays()
            .iter()
            .map(|d| d.visible_bounds())
            .find(|a| a.contains(&b.center()))
            .or_else(|| cx.primary_display().map(|d| d.visible_bounds()));
        if let Some(area) = area {
            let b = if area.contains(&b.center()) {
                fit(b, area)
            } else {
                fit(Bounds::centered_at(area.center(), b.size), area)
            };
            return if maximized {
                WindowBounds::Maximized(b)
            } else {
                WindowBounds::Windowed(b)
            };
        }
    }
    WindowBounds::Windowed(Bounds::centered(None, size(px(1024.), px(720.)), cx))
}

#[cfg(windows)]
pub(super) fn reset(window: &mut Window, cx: &App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    let Some(area) = window.display(cx).map(|d| d.visible_bounds()) else {
        return;
    };
    if window.is_fullscreen() {
        window.toggle_fullscreen();
    }
    if window.is_maximized() {
        window.zoom_window();
    }
    let b = fit(
        Bounds::centered_at(area.center(), size(px(1024.), px(720.))),
        area,
    );
    window.resize(b.size);
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return;
    };
    let physical = |p: gpui::Pixels| (f32::from(p) * window.scale_factor()).round() as i32;
    // SAFETY: the borrowed GPUI window owns this live HWND on the UI thread.
    unsafe {
        SetWindowPos(
            native.hwnd.get() as _,
            std::ptr::null_mut(),
            physical(b.origin.x),
            physical(b.origin.y),
            0,
            0,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
        );
    }
}

#[cfg(not(windows))]
pub(super) fn reset(window: &mut Window, _: &App) {
    window.resize(size(px(1024.), px(720.)));
}

#[test]
fn placement_validation_and_screen_fit() {
    assert!(parse("0 0 -1 700 false").is_none());
    assert!(parse("0 0 800 600 true junk").is_none());
    let (b, maximized) = parse("-300 75 1024 720 true").unwrap();
    assert!(maximized);
    let area = Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(600.)));
    assert_eq!(fit(b, area), area);
}
