//! Native Windows window geometry, mouse capture, multi-monitor DPI, and
//! Z-order hit-testing helpers used for cross-window tab dragging.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub fn contains(self, pt: ScreenPoint) -> bool {
        pt.x >= self.left && pt.x < self.right && pt.y >= self.top && pt.y < self.bottom
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeWindowGeometry {
    pub window_rect: ScreenRect,
    pub client_origin: ScreenPoint,
    pub client_width: i32,
    pub client_height: i32,
    pub dpi: u32,
    pub maximized: bool,
    pub minimized: bool,
    pub visible: bool,
}

impl NativeWindowGeometry {
    pub fn scale_factor(self) -> f32 {
        (self.dpi.max(96) as f32) / 96.0
    }

    pub fn frame_offset_x(self) -> i32 {
        self.client_origin.x - self.window_rect.left
    }

    pub fn frame_offset_y(self) -> i32 {
        self.client_origin.y - self.window_rect.top
    }

    pub fn client_to_screen(self, logical_x: f32, logical_y: f32) -> ScreenPoint {
        let s = self.scale_factor();
        ScreenPoint {
            x: self.client_origin.x + (logical_x * s).round() as i32,
            y: self.client_origin.y + (logical_y * s).round() as i32,
        }
    }

    pub fn screen_to_client_logical(self, pt: ScreenPoint) -> (f32, f32) {
        let s = self.scale_factor();
        (
            (pt.x - self.client_origin.x) as f32 / s,
            (pt.y - self.client_origin.y) as f32 / s,
        )
    }
}

/// Clamp a dragged/detached window's top-left screen position against `work_area`
/// so the titlebar stays reachable vertically (`[top, bottom - 48]`) and at least
/// `min(160, width / 2)` pixels remain accessible horizontally, while still
/// permitting free placement across multi-monitor setups (including negative
/// coordinates on left/top secondary monitors).
pub fn clamp_window_position(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    work_area: ScreenRect,
) -> (i32, i32) {
    let _ = height;
    let safe_width = width.max(0);
    let min_visible_x = (safe_width / 2).min(160);
    let min_x = work_area
        .left
        .saturating_add(min_visible_x)
        .saturating_sub(safe_width);
    let max_x = work_area.right.saturating_sub(min_visible_x);
    let clamped_x = if min_x <= max_x {
        x.clamp(min_x, max_x)
    } else {
        work_area.left
    };

    let min_y = work_area.top;
    let max_y = work_area.bottom.saturating_sub(48).max(min_y);
    let clamped_y = y.clamp(min_y, max_y);

    (clamped_x, clamped_y)
}

#[cfg(windows)]
mod imp {
    use super::{NativeWindowGeometry, ScreenPoint, ScreenRect};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE, VK_LBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetClientRect, GetCursorPos, GetWindowLongW, GetWindowRect,
        GetWindowThreadProcessId, HWND_TOP, IsIconic, IsWindowVisible, IsZoomed, SW_HIDE,
        SW_MAXIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPos, ShowWindow, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const DWMWA_CLOAKED: u32 = 14;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(
            hwnd: HWND,
            dw_attribute: u32,
            pv_attribute: *mut c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    fn is_own_process_window(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0u32;
        // SAFETY: `hwnd` is non-null and `pid` is a valid writable output pointer.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        pid == std::process::id()
    }

    pub fn cursor_screen_pos() -> Option<ScreenPoint> {
        let mut pt = POINT::default();
        // SAFETY: `pt` is a valid writable `POINT` struct.
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            Some(ScreenPoint { x: pt.x, y: pt.y })
        } else {
            None
        }
    }

    pub fn is_left_button_down() -> bool {
        // SAFETY: `GetAsyncKeyState` is a stateless Win32 query for a virtual-key code.
        (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) } as u16 & 0x8000) != 0
    }

    pub fn is_escape_pressed() -> bool {
        // SAFETY: `GetAsyncKeyState` is a stateless Win32 query for a virtual-key code.
        (unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE)) } as u16 & 0x8000) != 0
    }

    pub fn set_mouse_capture(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let raw = hwnd as HWND;
        if !is_own_process_window(raw) {
            return;
        }
        // SAFETY: `raw` is a non-null HWND verified to belong to the current process.
        unsafe {
            SetCapture(raw);
        }
    }

    pub fn release_mouse_capture() {
        // SAFETY: `ReleaseCapture` safely releases mouse capture for the calling thread if held.
        unsafe {
            let _ = ReleaseCapture();
        }
    }

    pub fn get_mouse_capture() -> Option<isize> {
        // SAFETY: `GetCapture` queries the calling thread's capture window with no preconditions.
        let raw = unsafe { GetCapture() };
        if raw.is_null() {
            None
        } else {
            Some(raw as isize)
        }
    }

    pub fn window_geometry(hwnd: isize) -> Option<NativeWindowGeometry> {
        if hwnd == 0 {
            return None;
        }
        let raw = hwnd as HWND;
        let mut win_rect = RECT::default();
        let mut client_rect = RECT::default();
        let mut origin = POINT { x: 0, y: 0 };

        // SAFETY: `raw` is non-null; all output structs are valid writable stack locals.
        unsafe {
            if GetWindowRect(raw, &mut win_rect) == 0 {
                return None;
            }
            if GetClientRect(raw, &mut client_rect) == 0 {
                return None;
            }
            if ClientToScreen(raw, &mut origin) == 0 {
                return None;
            }
            let raw_dpi = GetDpiForWindow(raw);
            let dpi = if raw_dpi == 0 { 96 } else { raw_dpi };
            let maximized = IsZoomed(raw) != 0;
            let minimized = IsIconic(raw) != 0;
            let visible = IsWindowVisible(raw) != 0;

            Some(NativeWindowGeometry {
                window_rect: ScreenRect {
                    left: win_rect.left,
                    top: win_rect.top,
                    right: win_rect.right,
                    bottom: win_rect.bottom,
                },
                client_origin: ScreenPoint {
                    x: origin.x,
                    y: origin.y,
                },
                client_width: client_rect.right - client_rect.left,
                client_height: client_rect.bottom - client_rect.top,
                dpi,
                maximized,
                minimized,
                visible,
            })
        }
    }

    pub fn monitor_work_area_at(pt: ScreenPoint) -> Option<ScreenRect> {
        let point = POINT { x: pt.x, y: pt.y };
        // SAFETY: `MonitorFromPoint` takes a `POINT` by value and returns a monitor handle or null.
        let hmonitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
        if hmonitor.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT::default(),
            rcWork: RECT::default(),
            dwFlags: 0,
        };
        // SAFETY: `hmonitor` is non-null and `info.cbSize` matches `size_of::<MONITORINFO>()`.
        if unsafe { GetMonitorInfoW(hmonitor, &mut info) } == 0 {
            return None;
        }
        Some(ScreenRect {
            left: info.rcWork.left,
            top: info.rcWork.top,
            right: info.rcWork.right,
            bottom: info.rcWork.bottom,
        })
    }

    pub fn move_window_screen(hwnd: isize, x: i32, y: i32, raise_top: bool) {
        if hwnd == 0 {
            return;
        }
        let raw = hwnd as HWND;
        if !is_own_process_window(raw) {
            return;
        }
        let flags = SWP_NOSIZE | SWP_NOACTIVATE | if raise_top { 0 } else { SWP_NOZORDER };
        let insert_after = if raise_top {
            HWND_TOP
        } else {
            std::ptr::null_mut()
        };
        // SAFETY: `raw` is a non-null HWND verified to belong to the current process.
        unsafe {
            let _ = SetWindowPos(raw, insert_after, x, y, 0, 0, flags);
        }
    }

    pub fn restore_if_maximized(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let raw = hwnd as HWND;
        if !is_own_process_window(raw) {
            return;
        }
        // SAFETY: `raw` is a non-null HWND verified to belong to the current process.
        unsafe {
            if IsZoomed(raw) != 0 {
                let _ = ShowWindow(raw, SW_RESTORE);
            }
        }
    }

    pub fn maximize_window(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let raw = hwnd as HWND;
        if !is_own_process_window(raw) {
            return;
        }
        // SAFETY: `raw` is a non-null HWND verified to belong to the current process.
        unsafe {
            let _ = ShowWindow(raw, SW_MAXIMIZE);
        }
    }

    pub fn set_window_visible(hwnd: isize, visible: bool) {
        if hwnd == 0 {
            return;
        }
        let raw = hwnd as HWND;
        if !is_own_process_window(raw) {
            return;
        }
        let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
        // SAFETY: `raw` is a non-null HWND verified to belong to the current process.
        unsafe {
            let _ = ShowWindow(raw, cmd);
        }
    }

    pub fn topmost_candidate_at_point(
        pt: ScreenPoint,
        ignore_hwnds: &[isize],
        candidate_hwnds: &[isize],
    ) -> Option<isize> {
        if candidate_hwnds.is_empty() {
            return None;
        }

        struct HitTestContext<'a> {
            pt: ScreenPoint,
            ignore_hwnds: &'a [isize],
            candidate_hwnds: &'a [isize],
            result: Option<isize>,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: isize) -> i32 {
            // SAFETY: `lparam` points to the stack-allocated `HitTestContext` for the
            // duration of the synchronous `EnumWindows` call.
            let ctx = unsafe { &mut *(lparam as *mut HitTestContext<'_>) };
            let raw_id = hwnd as isize;
            if ctx.ignore_hwnds.contains(&raw_id) {
                return 1;
            }

            // SAFETY: `hwnd` is a top-level window handle passed by `EnumWindows`.
            let visible_and_unminimized =
                unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
            if !visible_and_unminimized {
                return 1;
            }

            let mut cloaked: u32 = 0;
            // SAFETY: `hwnd` is valid for this callback and `cloaked` is a writable `u32`.
            let cloaked_hr = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    (&raw mut cloaked).cast(),
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if cloaked_hr == 0 && cloaked != 0 {
                return 1;
            }

            let is_candidate = ctx.candidate_hwnds.contains(&raw_id);
            if !is_candidate {
                // SAFETY: `hwnd` is valid for this callback; `GWL_EXSTYLE` is a standard index.
                let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
                let is_click_through =
                    (ex_style & WS_EX_TRANSPARENT) != 0 && (ex_style & WS_EX_LAYERED) != 0;
                let is_tool_window = (ex_style & WS_EX_TOOLWINDOW) != 0;
                if is_click_through || is_tool_window {
                    return 1;
                }
            }

            let mut win_rect = RECT::default();
            let got_rect = if !is_candidate {
                // SAFETY: `win_rect` is a writable `RECT` matching `size_of::<RECT>()`.
                let ext_hr = unsafe {
                    DwmGetWindowAttribute(
                        hwnd,
                        DWMWA_EXTENDED_FRAME_BOUNDS,
                        (&raw mut win_rect).cast(),
                        std::mem::size_of::<RECT>() as u32,
                    )
                };
                if ext_hr == 0 {
                    true
                } else {
                    // SAFETY: `hwnd` is valid and `win_rect` is a writable `RECT`.
                    unsafe { GetWindowRect(hwnd, &mut win_rect) != 0 }
                }
            } else {
                // SAFETY: `hwnd` is valid and `win_rect` is a writable `RECT`.
                unsafe { GetWindowRect(hwnd, &mut win_rect) != 0 }
            };
            if !got_rect {
                return 1;
            }

            let rect = ScreenRect {
                left: win_rect.left,
                top: win_rect.top,
                right: win_rect.right,
                bottom: win_rect.bottom,
            };
            if rect.width() <= 0 || rect.height() <= 0 {
                return 1;
            }

            if rect.contains(ctx.pt) {
                ctx.result = if is_candidate { Some(raw_id) } else { None };
                return 0;
            }

            1
        }

        let mut ctx = HitTestContext {
            pt,
            ignore_hwnds,
            candidate_hwnds,
            result: None,
        };
        // SAFETY: `EnumWindows` synchronously invokes `enum_proc` on the current thread
        // before returning, so `&raw mut ctx` remains valid for the entire enumeration.
        unsafe {
            EnumWindows(Some(enum_proc), (&raw mut ctx) as isize);
        }
        ctx.result
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{NativeWindowGeometry, ScreenPoint, ScreenRect};

    pub fn cursor_screen_pos() -> Option<ScreenPoint> {
        None
    }

    pub fn is_left_button_down() -> bool {
        false
    }

    pub fn is_escape_pressed() -> bool {
        false
    }

    pub fn set_mouse_capture(_hwnd: isize) {}

    pub fn release_mouse_capture() {}

    pub fn get_mouse_capture() -> Option<isize> {
        None
    }

    pub fn window_geometry(_hwnd: isize) -> Option<NativeWindowGeometry> {
        None
    }

    pub fn monitor_work_area_at(_pt: ScreenPoint) -> Option<ScreenRect> {
        None
    }

    pub fn move_window_screen(_hwnd: isize, _x: i32, _y: i32, _raise_top: bool) {}

    pub fn restore_if_maximized(_hwnd: isize) {}

    pub fn maximize_window(_hwnd: isize) {}

    pub fn set_window_visible(_hwnd: isize, _visible: bool) {}

    pub fn topmost_candidate_at_point(
        _pt: ScreenPoint,
        _ignore_hwnds: &[isize],
        _candidate_hwnds: &[isize],
    ) -> Option<isize> {
        None
    }
}

pub fn cursor_screen_pos() -> Option<ScreenPoint> {
    imp::cursor_screen_pos()
}

pub fn is_left_button_down() -> bool {
    imp::is_left_button_down()
}

pub fn is_escape_pressed() -> bool {
    imp::is_escape_pressed()
}

pub fn set_mouse_capture(hwnd: isize) {
    imp::set_mouse_capture(hwnd);
}

pub fn release_mouse_capture() {
    imp::release_mouse_capture();
}

pub fn get_mouse_capture() -> Option<isize> {
    imp::get_mouse_capture()
}

pub fn window_geometry(hwnd: isize) -> Option<NativeWindowGeometry> {
    imp::window_geometry(hwnd)
}

pub fn monitor_work_area_at(pt: ScreenPoint) -> Option<ScreenRect> {
    imp::monitor_work_area_at(pt)
}

pub fn move_window_screen(hwnd: isize, x: i32, y: i32, raise_top: bool) {
    imp::move_window_screen(hwnd, x, y, raise_top);
}

pub fn restore_if_maximized(hwnd: isize) {
    imp::restore_if_maximized(hwnd);
}

pub fn maximize_window(hwnd: isize) {
    imp::maximize_window(hwnd);
}

pub fn set_window_visible(hwnd: isize, visible: bool) {
    imp::set_window_visible(hwnd, visible);
}

pub fn topmost_candidate_at_point(
    pt: ScreenPoint,
    ignore_hwnds: &[isize],
    candidate_hwnds: &[isize],
) -> Option<isize> {
    imp::topmost_candidate_at_point(pt, ignore_hwnds, candidate_hwnds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_dpi_roundtrip_and_frame_offsets() {
        for dpi in [96u32, 120, 144, 192] {
            let geom = NativeWindowGeometry {
                window_rect: ScreenRect {
                    left: 100,
                    top: 50,
                    right: 1100,
                    bottom: 750,
                },
                client_origin: ScreenPoint { x: 108, y: 81 },
                client_width: 984,
                client_height: 661,
                dpi,
                maximized: false,
                minimized: false,
                visible: true,
            };

            assert_eq!(geom.frame_offset_x(), 8);
            assert_eq!(geom.frame_offset_y(), 31);
            assert!((geom.scale_factor() - (dpi as f32 / 96.0)).abs() < 1e-6);

            let logical_cases = [(0.0f32, 0.0f32), (120.0, 40.0), (333.5, 211.25)];
            for (lx, ly) in logical_cases {
                let screen = geom.client_to_screen(lx, ly);
                let (back_x, back_y) = geom.screen_to_client_logical(screen);
                // Rounding to physical pixels introduces at most 0.5 / scale_factor logical error.
                let tol = 0.5 / geom.scale_factor() + 1e-4;
                assert!(
                    (back_x - lx).abs() <= tol,
                    "dpi={dpi}: lx={lx}, back_x={back_x}, tol={tol}"
                );
                assert!(
                    (back_y - ly).abs() <= tol,
                    "dpi={dpi}: ly={ly}, back_y={back_y}, tol={tol}"
                );
            }
        }

        // Zero or sub-96 DPI clamps to 1.0 scale factor.
        let low_dpi = NativeWindowGeometry {
            window_rect: ScreenRect {
                left: 0,
                top: 0,
                right: 800,
                bottom: 600,
            },
            client_origin: ScreenPoint { x: 0, y: 0 },
            client_width: 800,
            client_height: 600,
            dpi: 0,
            maximized: false,
            minimized: false,
            visible: true,
        };
        assert_eq!(low_dpi.scale_factor(), 1.0);
    }

    #[test]
    fn clamp_window_position_primary_and_negative_secondary_monitor() {
        let primary = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        // Normal in-bounds position is preserved.
        assert_eq!(
            clamp_window_position(200, 120, 1000, 700, primary),
            (200, 120)
        );

        // Left, right, top, and bottom out-of-bounds clamping.
        // min_visible_x = min(160, 1000/2) = 160 => min_x = -840, max_x = 1760.
        assert_eq!(
            clamp_window_position(-1200, 100, 1000, 700, primary),
            (-840, 100)
        );
        assert_eq!(
            clamp_window_position(2500, 100, 1000, 700, primary),
            (1760, 100)
        );
        assert_eq!(
            clamp_window_position(300, -50, 1000, 700, primary),
            (300, 0)
        );
        assert_eq!(
            clamp_window_position(300, 1020, 1000, 700, primary),
            (300, 992)
        );

        // Narrow window uses width / 2 when smaller than 160.
        // width = 200 => min_visible_x = 100 => min_x = -100, max_x = 1820.
        assert_eq!(
            clamp_window_position(-300, 50, 200, 200, primary),
            (-100, 50)
        );
        assert_eq!(
            clamp_window_position(1900, 50, 200, 200, primary),
            (1820, 50)
        );

        // Negative-coordinate secondary monitor placed to the left of primary.
        let left_monitor = ScreenRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(
            clamp_window_position(-1500, 100, 1000, 700, left_monitor),
            (-1500, 100)
        );
        // min_x = -1920 + 160 - 1000 = -2760; max_x = 0 - 160 = -160.
        assert_eq!(
            clamp_window_position(-3200, -20, 1000, 700, left_monitor),
            (-2760, 0)
        );
        assert_eq!(
            clamp_window_position(50, 1100, 1000, 700, left_monitor),
            (-160, 992)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_cursor_and_monitor_work_area_smoke() {
        if let Some(pos) = cursor_screen_pos() {
            let work_area = monitor_work_area_at(pos)
                .expect("MONITOR_DEFAULTTONEAREST should resolve a valid monitor work area");
            assert!(work_area.width() > 0);
            assert!(work_area.height() > 0);
        } else {
            // Even in non-interactive sessions where GetCursorPos may fail, querying
            // the origin with MONITOR_DEFAULTTONEAREST should still succeed if a display exists.
            if let Some(work_area) = monitor_work_area_at(ScreenPoint { x: 0, y: 0 }) {
                assert!(work_area.width() > 0);
                assert!(work_area.height() > 0);
            }
        }
    }
}
