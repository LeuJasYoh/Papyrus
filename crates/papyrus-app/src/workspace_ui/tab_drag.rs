//! Browser-grade continuous tab drag state machine supporting:
//! - In-bar horizontal reordering with hysteresis (zero neighbor jitter) and edge auto-scroll
//! - Continuous tear-off detachment into an independent native window on the same mouse press
//! - Single-tab window dragging and seamless cross-window tab-bar snapping & merging
//! - Repeated detach / snap / re-detach / cross-window merge within one continuous drag
//! - Lossless Esc cancellation, invalid-drop / closed-window rollback, and capture-loss recovery

use super::TabId;
use crate::window_registry::WindowRegistry;
use gpui::{App, Bounds, Focusable, Global, Pixels, Window, WindowId, point, px, size};
use papyrus_platform::window_drag::{self, NativeWindowGeometry, ScreenPoint, ScreenRect};
use std::time::Duration;

/// Minimum pointer movement (logical px) before a press upgrades into a drag.
pub(crate) const DRAG_START_THRESHOLD_PX: f32 = 6.0;
/// Extra fraction of neighbor tab width required past midpoint before swapping slots.
pub(crate) const REORDER_HYSTERESIS_RATIO: f32 = 0.18;
/// Vertical logical distance outside the tab bar before tearing off into a window.
pub(crate) const TEAR_OFF_VERTICAL_PX: f32 = 34.0;
/// Horizontal logical distance outside the window bounds before tearing off.
pub(crate) const TEAR_OFF_HORIZONTAL_PX: f32 = 48.0;
/// Vertical capture margin above/below another window's tab bar for snapping in.
pub(crate) const SNAP_ENTER_TOP_PX: f32 = 22.0;
pub(crate) const SNAP_ENTER_BOTTOM_PX: f32 = 26.0;
pub(crate) const SNAP_ENTER_HORIZONTAL_PX: f32 = 18.0;
/// Wider exit margin while `recently_snapped` to prevent edge snap/detach flicker.
pub(crate) const SNAP_EXIT_VERTICAL_PX: f32 = 44.0;
pub(crate) const SNAP_EXIT_HORIZONTAL_PX: f32 = 56.0;
/// Edge auto-scroll hot zone inside an overflowing horizontal tab strip.
pub(crate) const EDGE_AUTOSCROLL_ZONE_PX: f32 = 36.0;
/// Default logical origin of tab 0 inside a newly detached window (below 30px menu bar).
const DETACHED_FIRST_TAB_ORIGIN_X: f32 = 0.0;
const DETACHED_FIRST_TAB_ORIGIN_Y: f32 = 30.0;

/// Per-frame logical client-coordinate geometry captured during tab bar prepaint.
#[derive(Default, Clone, Debug)]
pub(crate) struct TabBarLayout {
    pub bar_bounds: Option<Bounds<Pixels>>,
    pub scroll_bounds: Option<Bounds<Pixels>>,
    pub tabs: Vec<(TabId, Bounds<Pixels>)>,
}

impl TabBarLayout {
    pub fn clear(&mut self) {
        self.bar_bounds = None;
        self.scroll_bounds = None;
        self.tabs.clear();
    }

    pub fn bar_rect_f32(&self) -> Option<(f32, f32, f32, f32)> {
        let b = self.bar_bounds?;
        Some((
            f32::from(b.left()),
            f32::from(b.top()),
            f32::from(b.right()),
            f32::from(b.bottom()),
        ))
    }

    pub fn tab_spans(&self) -> Vec<(TabId, f32, f32)> {
        self.tabs
            .iter()
            .map(|(id, b)| (*id, f32::from(b.left()), f32::from(b.size.width)))
            .collect()
    }

    pub fn rect_of(&self, tab_id: TabId) -> Option<Bounds<Pixels>> {
        self.tabs
            .iter()
            .find(|(id, _)| *id == tab_id)
            .map(|(_, b)| *b)
    }
}

/// Visual state read by `Papyrus::tab_bar` during rendering.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TabBarDragVisual {
    pub dragged_tab: TabId,
    /// Exact window-client logical X coordinate for the floating dragged tab's
    /// left edge (`cursor_client_x - grab_in_tab_x`), locking the floating tab
    /// 1:1 to the mouse cursor across slot swaps and edge auto-scrolling.
    pub float_left_client: f32,
    /// Measured logical width of the dragged tab (fallback on frame 0 of snap).
    pub tab_width: f32,
    /// Logical insertion slot index (`0..=tab_count`) for drop indicator highlight.
    pub insert_slot: usize,
    /// True when the bar is actively hosting a cross-window snapped tab.
    pub is_cross_window_target: bool,
}

#[derive(Clone, Debug)]
struct DragSession {
    tab_id: TabId,
    /// Original window and index for lossless Esc rollback.
    origin_window: WindowId,
    origin_index: usize,
    origin_was_single_tab: bool,
    origin_was_maximized: bool,
    origin_window_rect: Option<ScreenRect>,
    /// Pointer screen coordinate when left button pressed.
    press_screen: ScreenPoint,
    /// Logical offset of pointer inside the dragged tab's rect.
    grab_in_tab_x: f32,
    grab_in_tab_y: f32,
    tab_width: f32,
    /// Window currently owning the tab (either in-bar host or standalone dragging window).
    current_window: WindowId,
    /// Hidden empty single-tab window kept alive during the drag so repeated
    /// snap -> detach or Esc cancel is instant and zero-flicker, and only closed
    /// after final drop confirms the target owns the tab.
    hidden_vacated_window: Option<WindowId>,
    /// Whether `hidden_vacated_window` was created synthetically during this drag
    /// (vs being the user's original single-tab window).
    created_detached_window: Option<WindowId>,
    /// True once Win32 `GetCapture()` has been observed on our drag host so we
    /// reliably detect external capture loss (Alt+Tab, Win key, UAC) and cancel.
    capture_observed: bool,
    /// Current phase of the drag.
    phase: DragPhase,
    /// If true, driven by unit tests without polling OS `GetAsyncKeyState`.
    synthetic_test: bool,
    /// Monotonic generation to invalidate stale 16ms watchdog ticks.
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DragPhase {
    PendingPress,
    InBar {
        float_left_client: f32,
        insert_slot: usize,
        recently_snapped: bool,
    },
    DraggingWindow,
}

#[derive(Clone, Copy, Debug)]
enum NativeOp {
    RestoreIfMaximized(isize),
    Maximize(isize),
    MoveWindow {
        hwnd: isize,
        x: i32,
        y: i32,
        raise_top: bool,
    },
    SetVisible {
        hwnd: isize,
        visible: bool,
    },
    SetCapture(isize),
    ReleaseCapture,
    ActivateHwnd(isize),
}

fn execute_native_ops(ops: &[NativeOp]) {
    for &op in ops {
        match op {
            NativeOp::RestoreIfMaximized(hwnd) => window_drag::restore_if_maximized(hwnd),
            NativeOp::Maximize(hwnd) => window_drag::maximize_window(hwnd),
            NativeOp::MoveWindow {
                hwnd,
                x,
                y,
                raise_top,
            } => window_drag::move_window_screen(hwnd, x, y, raise_top),
            NativeOp::SetVisible { hwnd, visible } => {
                window_drag::set_window_visible(hwnd, visible)
            }
            NativeOp::SetCapture(hwnd) => window_drag::set_mouse_capture(hwnd),
            NativeOp::ReleaseCapture => window_drag::release_mouse_capture(),
            NativeOp::ActivateHwnd(hwnd) => papyrus_platform::single_instance::activate_hwnd(hwnd),
        }
    }
}

#[derive(Default)]
pub(crate) struct TabDragController {
    session: Option<DragSession>,
    clock: u64,
    move_deferred: bool,
    up_deferred: bool,
    pending_native_ops: Vec<NativeOp>,
    native_flush_scheduled: bool,
}

impl Global for TabDragController {}

impl TabDragController {
    fn queue_native_op(cx: &mut App, op: NativeOp) {
        let ctrl = cx.default_global::<Self>();
        if let NativeOp::MoveWindow { hwnd, .. } = op {
            // Coalesce consecutive moves for the same window so we never stack redundant SetWindowPos calls.
            if let Some(NativeOp::MoveWindow {
                hwnd: prev_hwnd, ..
            }) = ctrl.pending_native_ops.last()
                && *prev_hwnd == hwnd
            {
                ctrl.pending_native_ops.pop();
            }
        }
        ctrl.pending_native_ops.push(op);
        if !ctrl.native_flush_scheduled {
            ctrl.native_flush_scheduled = true;
            cx.spawn(async move |cx| {
                let ops = cx.update(|cx| {
                    let ctrl = cx.default_global::<Self>();
                    ctrl.native_flush_scheduled = false;
                    std::mem::take(&mut ctrl.pending_native_ops)
                });
                // Runs on the GPUI foreground (Win32 UI) thread strictly OUTSIDE any `App`
                // RefCell borrow, so synchronous Win32 WM_MOVE / WM_ACTIVATE callbacks
                // never trigger GPUI `RefCell already borrowed` re-entrancy errors.
                execute_native_ops(&ops);
            })
            .detach();
        }
    }

    fn take_native_ops(cx: &mut App) -> Vec<NativeOp> {
        let ctrl = cx.default_global::<Self>();
        std::mem::take(&mut ctrl.pending_native_ops)
    }
    pub fn visual_for_window(cx: &App, window_id: WindowId) -> Option<TabBarDragVisual> {
        let ctrl = cx.try_global::<Self>()?;
        let s = ctrl.session.as_ref()?;
        if s.current_window != window_id {
            return None;
        }
        match s.phase {
            DragPhase::InBar {
                float_left_client,
                insert_slot,
                ..
            } => Some(TabBarDragVisual {
                dragged_tab: s.tab_id,
                float_left_client,
                tab_width: s.tab_width,
                insert_slot,
                is_cross_window_target: s.current_window != s.origin_window,
            }),
            _ => None,
        }
    }

    pub fn is_dragging(cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|c| c.session.as_ref())
            .is_some_and(|s| !matches!(s.phase, DragPhase::PendingPress))
    }

    pub fn has_pending_or_active(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|c| c.session.is_some())
    }

    fn has_pending_capture_op(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|c| {
            c.pending_native_ops
                .iter()
                .any(|op| matches!(op, NativeOp::SetCapture(_)))
        })
    }

    fn check_capture_health(cx: &mut App) -> bool {
        if Self::has_pending_capture_op(cx) {
            return true;
        }
        let Some((is_active_drag, synthetic, already_observed)) = cx
            .try_global::<Self>()
            .and_then(|c| c.session.as_ref())
            .map(|s| {
                (
                    !matches!(s.phase, DragPhase::PendingPress),
                    s.synthetic_test,
                    s.capture_observed,
                )
            })
        else {
            return false;
        };
        if !is_active_drag || synthetic {
            return true;
        }
        if window_drag::get_mouse_capture().is_some() {
            if !already_observed && let Some(s) = cx.default_global::<Self>().session.as_mut() {
                s.capture_observed = true;
            }
            true
        } else if already_observed {
            log::debug!("tab_drag: OS mouse capture lost externally -> lossless cancel");
            Self::cancel_active(cx);
            false
        } else {
            true
        }
    }

    /// Begin tracking a left-button press on a tab. Does not disturb normal clicks
    /// until movement crosses `DRAG_START_THRESHOLD_PX`.
    ///
    /// Receives source tab metadata directly from the caller so it never re-borrows
    /// the source `Entity<Papyrus>` while inside a GPUI listener closure.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_press(
        window_id: WindowId,
        tab_id: TabId,
        tab_index: usize,
        pointer_client_logical: gpui::Point<Pixels>,
        busy: bool,
        tab_count: usize,
        tab_rect: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &mut App,
    ) {
        if Self::has_pending_or_active(cx) {
            // Finalize any lingering drag cleanly (releasing capture & vacated windows)
            // via defer so we never re-borrow the active dispatch window.
            cx.defer(Self::finish_active);
            return;
        }
        if busy || tab_count == 0 {
            log::debug!("tab_drag: begin_press ignored busy={busy} tab_count={tab_count}");
            return;
        }
        let hwnd = crate::window_registry::native_hwnd(window)
            .or_else(|| WindowRegistry::hwnd_for(cx, window_id));
        let geom = hwnd.and_then(window_drag::window_geometry);
        let press_screen = window_drag::cursor_screen_pos().unwrap_or_else(|| {
            if let Some(g) = geom {
                g.client_to_screen(
                    f32::from(pointer_client_logical.x),
                    f32::from(pointer_client_logical.y),
                )
            } else {
                ScreenPoint {
                    x: f32::from(pointer_client_logical.x).round() as i32,
                    y: f32::from(pointer_client_logical.y).round() as i32,
                }
            }
        });
        log::debug!(
            "tab_drag: begin_press win={window_id:?} tab={tab_id:?} idx={tab_index} count={tab_count} client=({:.1},{:.1}) screen=({},{}) hwnd={hwnd:?}",
            f32::from(pointer_client_logical.x),
            f32::from(pointer_client_logical.y),
            press_screen.x,
            press_screen.y
        );
        let (grab_x, grab_y, tab_width) = if let Some(rect) = tab_rect {
            let w = f32::from(rect.size.width).max(60.0);
            let h = f32::from(rect.size.height).max(24.0);
            (
                (f32::from(pointer_client_logical.x) - f32::from(rect.left())).clamp(8.0, w - 8.0),
                (f32::from(pointer_client_logical.y) - f32::from(rect.top())).clamp(4.0, h - 4.0),
                w,
            )
        } else {
            (48.0, 16.0, 128.0)
        };

        let ctrl = cx.default_global::<Self>();
        ctrl.clock = ctrl.clock.wrapping_add(1);
        let generation = ctrl.clock;
        ctrl.session = Some(DragSession {
            tab_id,
            origin_window: window_id,
            origin_index: tab_index,
            origin_was_single_tab: tab_count == 1,
            origin_was_maximized: geom.is_some_and(|g| g.maximized),
            origin_window_rect: geom.map(|g| g.window_rect),
            press_screen,
            grab_in_tab_x: grab_x,
            grab_in_tab_y: grab_y,
            tab_width,
            current_window: window_id,
            hidden_vacated_window: None,
            created_detached_window: None,
            capture_observed: false,
            phase: DragPhase::PendingPress,
            synthetic_test: false,
            generation,
        });
        let cadence = window
            .refresh_interval(cx)
            .unwrap_or(Duration::from_micros(16_667))
            .clamp(Duration::from_millis(4), Duration::from_micros(16_667));
        Self::spawn_watchdog(generation, cadence, cx);
    }

    fn spawn_watchdog(generation: u64, cadence: Duration, cx: &mut App) {
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(cadence).await;
                let (keep_going, ops) = cx.update(|cx| {
                    let Some(s) = cx
                        .try_global::<Self>()
                        .and_then(|c| c.session.as_ref())
                        .filter(|s| s.generation == generation)
                    else {
                        return (false, Vec::new());
                    };
                    if s.synthetic_test {
                        return (false, Vec::new());
                    }
                    if window_drag::is_escape_pressed() {
                        Self::cancel_active(cx);
                        return (false, Self::take_native_ops(cx));
                    }
                    if !window_drag::is_left_button_down() {
                        log::debug!("tab_drag: watchdog saw LBUTTON up -> finish_active");
                        Self::finish_active(cx);
                        return (false, Self::take_native_ops(cx));
                    }
                    if !Self::check_capture_health(cx) {
                        return (false, Self::take_native_ops(cx));
                    }
                    if let Some(pt) = window_drag::cursor_screen_pos() {
                        Self::step_pointer_screen(pt, cx);
                    }
                    let alive = cx
                        .try_global::<Self>()
                        .and_then(|c| c.session.as_ref())
                        .is_some_and(|s| s.generation == generation);
                    (alive, Self::take_native_ops(cx))
                });
                if !ops.is_empty() {
                    execute_native_ops(&ops);
                }
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Defer mouse-move handling until the active GPUI window event finishes
    /// so cross-window `WindowHandle::update` never collides with the borrowed
    /// dispatch window.
    pub fn schedule_mouse_move(cx: &mut App) {
        if !Self::has_pending_or_active(cx) {
            return;
        }
        let ctrl = cx.default_global::<Self>();
        if ctrl.move_deferred {
            return;
        }
        ctrl.move_deferred = true;
        cx.defer(|cx| {
            cx.default_global::<Self>().move_deferred = false;
            Self::on_mouse_move(cx);
        });
    }

    /// Defer mouse-up handling until the active GPUI window event finishes.
    /// This also guarantees tab `on_click` sees the true `is_dragging` state
    /// during dispatch before `finish_active` clears the session.
    pub fn schedule_mouse_up(cx: &mut App) {
        if !Self::has_pending_or_active(cx) {
            return;
        }
        let ctrl = cx.default_global::<Self>();
        if ctrl.up_deferred {
            return;
        }
        ctrl.up_deferred = true;
        cx.defer(|cx| {
            cx.default_global::<Self>().up_deferred = false;
            Self::on_mouse_up(cx);
        });
    }

    /// Process a mouse-move event dispatched to any Papyrus window.
    pub fn on_mouse_move(cx: &mut App) {
        let active = cx
            .try_global::<Self>()
            .and_then(|c| c.session.as_ref())
            .map(|s| s.synthetic_test);
        let Some(synthetic) = active else {
            return;
        };
        if !synthetic {
            if window_drag::is_escape_pressed() {
                Self::cancel_active(cx);
                return;
            }
            if !window_drag::is_left_button_down() {
                Self::finish_active(cx);
                return;
            }
            if !Self::check_capture_health(cx) {
                return;
            }
        }
        if let Some(pt) = window_drag::cursor_screen_pos() {
            Self::step_pointer_screen(pt, cx);
        }
    }

    pub fn on_mouse_up(cx: &mut App) {
        if !Self::has_pending_or_active(cx) {
            return;
        }
        Self::finish_active(cx);
    }

    pub fn on_window_closed(closed_id: WindowId, cx: &mut App) {
        let action = {
            let Some(ctrl) = cx.try_global::<Self>() else {
                return;
            };
            let Some(s) = ctrl.session.as_ref() else {
                return;
            };
            if s.current_window == closed_id {
                Some(0u8) // current host closed -> abort drag cleanly
            } else if s.hidden_vacated_window == Some(closed_id)
                || s.origin_window == closed_id
                || s.created_detached_window == Some(closed_id)
            {
                Some(1u8) // clear stale reference
            } else {
                None
            }
        };
        match action {
            Some(0) => {
                let hidden_to_close = {
                    let ctrl = cx.default_global::<Self>();
                    ctrl.session
                        .take()
                        .and_then(|s| s.hidden_vacated_window)
                        .filter(|w| *w != closed_id)
                };
                Self::queue_native_op(cx, NativeOp::ReleaseCapture);
                if let Some(vacated) = hidden_to_close {
                    cx.defer(move |cx| close_vacated_window_safely(vacated, cx));
                }
            }
            Some(1) => {
                let ctrl = cx.default_global::<Self>();
                if let Some(s) = ctrl.session.as_mut() {
                    if s.hidden_vacated_window == Some(closed_id) {
                        s.hidden_vacated_window = None;
                    }
                    if s.created_detached_window == Some(closed_id) {
                        s.created_detached_window = None;
                    }
                }
            }
            _ => {}
        }
    }

    /// Core per-frame pointer progression using physical screen coordinates.
    pub fn step_pointer_screen(cursor: ScreenPoint, cx: &mut App) {
        let Some(snapshot) = cx.try_global::<Self>().and_then(|c| c.session.clone()) else {
            return;
        };

        match snapshot.phase {
            DragPhase::PendingPress => {
                let hwnd = WindowRegistry::hwnd_for(cx, snapshot.current_window);
                let scale = hwnd
                    .and_then(window_drag::window_geometry)
                    .map_or(1.0, NativeWindowGeometry::scale_factor);
                let dx = (cursor.x - snapshot.press_screen.x) as f32 / scale;
                let dy = (cursor.y - snapshot.press_screen.y) as f32 / scale;
                if (dx * dx + dy * dy).sqrt() < DRAG_START_THRESHOLD_PX {
                    return;
                }
                // Upgrade PendingPress -> active drag.
                log::debug!(
                    "tab_drag: threshold crossed dx={dx:.1} dy={dy:.1} cursor=({},{})",
                    cursor.x,
                    cursor.y
                );
                let Some(handle) = WindowRegistry::handle_for(cx, snapshot.current_window) else {
                    Self::cancel_active(cx);
                    return;
                };
                let (tab_count, current_idx) = handle
                    .update(cx, |app, w, cx| {
                        // Dismiss any active OS IME composition cleanly before dragging
                        // so floating candidate windows never linger at stale coordinates.
                        app.editor.update(cx, |e, c| e.cancel_ime(w, c));
                        if app.busy || app.is_tab_saving(snapshot.tab_id) {
                            return (0, None);
                        }
                        let idx = app.index_of_tab_id(snapshot.tab_id);
                        if let Some(i) = idx {
                            app.select_tab_by_index(i, w, cx);
                        }
                        (app.tab_count(), app.index_of_tab_id(snapshot.tab_id))
                    })
                    .unwrap_or((0, None));
                let Some(idx) = current_idx else {
                    Self::cancel_active(cx);
                    return;
                };

                if tab_count <= 1 {
                    // Single-tab window: dragging the sole tab moves the entire window smoothly
                    // and enables snapping into any other Papyrus window's tab bar.
                    if let Some(h) = hwnd {
                        Self::queue_native_op(cx, NativeOp::RestoreIfMaximized(h));
                        Self::queue_native_op(cx, NativeOp::SetCapture(h));
                    }
                    let ctrl = cx.default_global::<Self>();
                    if let Some(s) = ctrl.session.as_mut() {
                        s.phase = DragPhase::DraggingWindow;
                    }
                    Self::step_dragging_window(cursor, cx);
                } else {
                    if let Some(h) = hwnd {
                        Self::queue_native_op(cx, NativeOp::SetCapture(h));
                    }
                    let init_float_left = hwnd
                        .and_then(window_drag::window_geometry)
                        .map_or(0.0, |g| {
                            g.screen_to_client_logical(cursor).0 - snapshot.grab_in_tab_x
                        });
                    let ctrl = cx.default_global::<Self>();
                    if let Some(s) = ctrl.session.as_mut() {
                        s.phase = DragPhase::InBar {
                            float_left_client: init_float_left,
                            insert_slot: idx,
                            recently_snapped: false,
                        };
                    }
                    Self::step_in_bar(cursor, cx);
                }
            }
            DragPhase::InBar { .. } => {
                Self::step_in_bar(cursor, cx);
            }
            DragPhase::DraggingWindow => {
                Self::step_dragging_window(cursor, cx);
            }
        }
    }

    fn step_in_bar(cursor: ScreenPoint, cx: &mut App) {
        let Some(s) = cx.try_global::<Self>().and_then(|c| c.session.clone()) else {
            return;
        };
        let DragPhase::InBar {
            recently_snapped, ..
        } = s.phase
        else {
            return;
        };
        let Some(handle) = WindowRegistry::handle_for(cx, s.current_window) else {
            Self::cancel_active(cx);
            return;
        };
        let Some(hwnd) = WindowRegistry::hwnd_for(cx, s.current_window) else {
            return;
        };
        let Some(geom) = window_drag::window_geometry(hwnd) else {
            return;
        };
        let (cx_log, cy_log) = geom.screen_to_client_logical(cursor);

        let (bar_rect, scroll_rect, tab_spans, current_idx, tab_count) = handle
            .read_with(cx, |app, _| {
                let layout = app.tab_bar_layout.borrow();
                (
                    layout.bar_rect_f32(),
                    layout
                        .scroll_bounds
                        .map(|b| (f32::from(b.left()), f32::from(b.right()))),
                    layout.tab_spans(),
                    app.index_of_tab_id(s.tab_id),
                    app.tab_count(),
                )
            })
            .unwrap_or((None, None, Vec::new(), None, 0));

        let Some(current_idx) = current_idx else {
            Self::cancel_active(cx);
            return;
        };

        let bar_rect = bar_rect.unwrap_or((
            0.0,
            30.0,
            geom.client_width as f32 / geom.scale_factor(),
            63.0,
        ));

        // Clear the entry hysteresis once the pointer comfortably settles inside the target tab bar.
        let inside_core_bar = cy_log >= bar_rect.1 - 4.0
            && cy_log <= bar_rect.3 + 4.0
            && cx_log >= bar_rect.0
            && cx_log <= bar_rect.2;
        let effective_recently_snapped = recently_snapped && !inside_core_bar;

        // Check tear-off threshold.
        if should_tear_off(bar_rect, (cx_log, cy_log), effective_recently_snapped) {
            if tab_count <= 1 {
                // Sole tab in window: switch directly to dragging the window itself.
                Self::queue_native_op(cx, NativeOp::RestoreIfMaximized(hwnd));
                let ctrl = cx.default_global::<Self>();
                if let Some(sess) = ctrl.session.as_mut() {
                    sess.phase = DragPhase::DraggingWindow;
                }
                let _ = handle.update(cx, |_, _, cx| cx.notify());
                Self::step_dragging_window(cursor, cx);
                return;
            }
            if Self::tear_off_into_window(cursor, cx) {
                Self::step_dragging_window(cursor, cx);
                return;
            }
        }

        // Edge auto-scroll when the horizontal tab strip overflows, strictly clamped
        // to `[-max_offset.x, 0.0]` so the strip never scrolls past the last tab.
        if let Some((scroll_left, scroll_right)) = scroll_rect {
            let delta = compute_edge_autoscroll_delta(scroll_left, scroll_right, cx_log);
            if delta.abs() > 0.1 {
                let _ = handle.update(cx, |app, _, cx| {
                    let cur = app.tab_scroll_handle.offset();
                    let max_scroll = f32::from(app.tab_scroll_handle.max_offset().x).max(0.0);
                    let next_x = (f32::from(cur.x) + delta).clamp(-max_scroll, 0.0);
                    if (next_x - f32::from(cur.x)).abs() > 0.05 {
                        app.tab_scroll_handle.set_offset(point(px(next_x), cur.y));
                        cx.notify();
                    }
                });
            }
        }

        // Compute cursor-locked floating position & hysteresis-protected reorder slot.
        let dragged_left_x = cx_log - s.grab_in_tab_x;
        let dragged_center_x = dragged_left_x + s.tab_width * 0.5;

        let target_idx = compute_reorder_target_index(
            &tab_spans,
            current_idx,
            dragged_center_x,
            REORDER_HYSTERESIS_RATIO,
        );

        let final_idx = if target_idx != current_idx {
            let moved = handle
                .update(cx, |app, _, cx| {
                    app.reorder_tab(current_idx, target_idx, cx)
                })
                .unwrap_or(false);
            log::debug!(
                "tab_drag: reorder {current_idx} -> {target_idx} moved={moved} cx_log={cx_log:.1}"
            );
            if moved { target_idx } else { current_idx }
        } else {
            current_idx
        };

        let ctrl = cx.default_global::<Self>();
        if let Some(sess) = ctrl.session.as_mut() {
            sess.phase = DragPhase::InBar {
                float_left_client: dragged_left_x,
                insert_slot: final_idx,
                recently_snapped: effective_recently_snapped,
            };
        }
        let _ = handle.update(cx, |_, _, cx| cx.notify());
    }

    /// Tear the dragged tab out of its current multi-tab host window into either
    /// the previously hidden vacated window (zero flicker) or a brand new window.
    fn tear_off_into_window(cursor: ScreenPoint, cx: &mut App) -> bool {
        let Some(s) = cx.try_global::<Self>().and_then(|c| c.session.clone()) else {
            return false;
        };
        let src_win = s.current_window;
        let Some(src_handle) = WindowRegistry::handle_for(cx, src_win) else {
            return false;
        };

        // Re-use a previously hidden single-tab window if one exists (instant, zero flicker).
        if let Some(reuse_win) = s.hidden_vacated_window
            && reuse_win != src_win
            && WindowRegistry::handle_for(cx, reuse_win).is_some()
            && transfer_tab_between_windows(src_win, reuse_win, s.tab_id, 0, cx).is_ok()
        {
            if let Some(reuse_hwnd) = WindowRegistry::hwnd_for(cx, reuse_win) {
                if let Some((fx, fy)) = compute_window_position_under_cursor(
                    reuse_hwnd,
                    cursor,
                    s.grab_in_tab_x,
                    s.grab_in_tab_y,
                ) {
                    Self::queue_native_op(
                        cx,
                        NativeOp::MoveWindow {
                            hwnd: reuse_hwnd,
                            x: fx,
                            y: fy,
                            raise_top: true,
                        },
                    );
                }
                Self::queue_native_op(
                    cx,
                    NativeOp::SetVisible {
                        hwnd: reuse_hwnd,
                        visible: true,
                    },
                );
                Self::queue_native_op(cx, NativeOp::SetCapture(reuse_hwnd));
            }
            let ctrl = cx.default_global::<Self>();
            if let Some(sess) = ctrl.session.as_mut() {
                sess.current_window = reuse_win;
                sess.hidden_vacated_window = None;
                sess.capture_observed = false;
                sess.phase = DragPhase::DraggingWindow;
            }
            let _ = src_handle.update(cx, |_, _, cx| cx.notify());
            return true;
        }

        // First-time tear-off from a multi-tab window: extract DetachedTab and spawn a new window.
        let src_meta = src_handle
            .update(cx, |app, window, cx| {
                if app.busy || app.tab_count() <= 1 || app.is_tab_saving(s.tab_id) {
                    return None;
                }
                let orig_idx = app.index_of_tab_id(s.tab_id)?;
                let vp = window.viewport_size();
                let w = f32::from(vp.width).clamp(760.0, 1280.0);
                let h = f32::from(vp.height).clamp(520.0, 860.0);
                let payload = app.extract_tab_for_migration(s.tab_id, window, cx)?;
                Some((
                    payload,
                    orig_idx,
                    size(px(w), px(h)),
                    app.safe_mode,
                    app.settings.clone(),
                    app.session_state.clone(),
                    app.record_history.clone(),
                ))
            })
            .ok()
            .flatten();

        let Some((payload, orig_idx, win_size, safe_mode, settings, history, recording)) = src_meta
        else {
            return false;
        };

        let src_scale = WindowRegistry::hwnd_for(cx, src_win)
            .and_then(window_drag::window_geometry)
            .map_or(1.0, NativeWindowGeometry::scale_factor);
        let init_x = (cursor.x as f32 / src_scale) - DETACHED_FIRST_TAB_ORIGIN_X - s.grab_in_tab_x;
        let init_y = (cursor.y as f32 / src_scale) - DETACHED_FIRST_TAB_ORIGIN_Y - s.grab_in_tab_y;
        let logical_bounds = Bounds::new(point(px(init_x), px(init_y)), win_size);

        let (new_win_id, new_handle, new_hwnd) =
            match crate::window_registry::open_detached_tab_window(
                payload,
                logical_bounds,
                safe_mode,
                settings,
                history,
                recording,
                false,
                cx,
            ) {
                Ok(opened) => opened,
                Err(returned_payload) => {
                    // Lossless rollback: restore the extracted tab right back into `src_win`.
                    let _ = src_handle.update(cx, |app, window, cx| {
                        app.insert_migrated_tab(*returned_payload, orig_idx, window, cx);
                    });
                    return false;
                }
            };

        if let Some(h) = new_hwnd {
            if let Some((fx, fy)) =
                compute_window_position_under_cursor(h, cursor, s.grab_in_tab_x, s.grab_in_tab_y)
            {
                Self::queue_native_op(
                    cx,
                    NativeOp::MoveWindow {
                        hwnd: h,
                        x: fx,
                        y: fy,
                        raise_top: true,
                    },
                );
            }
            Self::queue_native_op(cx, NativeOp::SetCapture(h));
        }

        let ctrl = cx.default_global::<Self>();
        if let Some(sess) = ctrl.session.as_mut() {
            sess.current_window = new_win_id;
            sess.created_detached_window = Some(new_win_id);
            sess.capture_observed = false;
            sess.phase = DragPhase::DraggingWindow;
        }
        let _ = src_handle.update(cx, |_, _, cx| cx.notify());
        let _ = new_handle.update(cx, |_, _, cx| cx.notify());
        true
    }

    fn step_dragging_window(cursor: ScreenPoint, cx: &mut App) {
        let Some(s) = cx.try_global::<Self>().and_then(|c| c.session.clone()) else {
            return;
        };
        let drag_win = s.current_window;
        let Some(drag_hwnd) = WindowRegistry::hwnd_for(cx, drag_win) else {
            return;
        };

        // Check whether the cursor is hovering over another unoccluded Papyrus window's tab bar.
        if let Some((target_win, target_hwnd, insert_slot)) = find_snap_target(
            cursor,
            drag_win,
            drag_hwnd,
            s.hidden_vacated_window,
            s.tab_id,
            cx,
        ) && transfer_tab_between_windows(drag_win, target_win, s.tab_id, insert_slot, cx)
            .is_ok()
        {
            // Transfer capture to `target_hwnd` BEFORE hiding `drag_hwnd` so Win32
            // never experiences a transient `GetCapture() == NULL` window gap.
            Self::queue_native_op(cx, NativeOp::SetCapture(target_hwnd));
            Self::queue_native_op(
                cx,
                NativeOp::SetVisible {
                    hwnd: drag_hwnd,
                    visible: false,
                },
            );

            let init_float_left = window_drag::window_geometry(target_hwnd).map_or(0.0, |g| {
                g.screen_to_client_logical(cursor).0 - s.grab_in_tab_x
            });
            let ctrl = cx.default_global::<Self>();
            if let Some(sess) = ctrl.session.as_mut() {
                sess.current_window = target_win;
                sess.hidden_vacated_window = Some(drag_win);
                sess.capture_observed = false;
                sess.phase = DragPhase::InBar {
                    float_left_client: init_float_left,
                    insert_slot,
                    recently_snapped: true,
                };
            }
            if let Some(target_handle) = WindowRegistry::handle_for(cx, target_win) {
                let _ = target_handle.update(cx, |_, _, cx| cx.notify());
            }
            return;
        }

        // Otherwise move the detached/single-tab window smoothly 1:1 with the cursor.
        if let Some((fx, fy)) = compute_window_position_under_cursor(
            drag_hwnd,
            cursor,
            s.grab_in_tab_x,
            s.grab_in_tab_y,
        ) {
            Self::queue_native_op(
                cx,
                NativeOp::MoveWindow {
                    hwnd: drag_hwnd,
                    x: fx,
                    y: fy,
                    raise_top: true,
                },
            );
        }
    }

    /// Commit the drag at its current valid position and clean up any vacated window.
    pub fn finish_active(cx: &mut App) {
        let Some(s) = cx.default_global::<Self>().session.take() else {
            return;
        };
        if !s.synthetic_test {
            Self::queue_native_op(cx, NativeOp::ReleaseCapture);
        }
        if matches!(s.phase, DragPhase::PendingPress) {
            return;
        }

        // Only destroy a vacated single-tab window AFTER confirming the current host
        // window genuinely owns the transferred tab.
        if let Some(vacated_win) = s.hidden_vacated_window
            && vacated_win != s.current_window
        {
            let target_confirmed = WindowRegistry::handle_for(cx, s.current_window)
                .and_then(|h| {
                    h.read_with(cx, |app, _| app.index_of_tab_id(s.tab_id).is_some())
                        .ok()
                })
                .unwrap_or(false);
            if target_confirmed {
                close_vacated_window_safely(vacated_win, cx);
            }
        }

        // Activate the final host window and focus the moved tab's editor.
        if let Some(host_handle) = WindowRegistry::handle_for(cx, s.current_window) {
            let hwnd = WindowRegistry::hwnd_for(cx, s.current_window);
            let _ = host_handle.update(cx, |app, window, cx| {
                if let Some(idx) = app.index_of_tab_id(s.tab_id) {
                    app.select_tab_by_index(idx, window, cx);
                }
                app.editor.read(cx).focus_handle(cx).focus(window, cx);
                cx.notify();
            });
            if !s.synthetic_test
                && let Some(h) = hwnd
            {
                Self::queue_native_op(cx, NativeOp::ActivateHwnd(h));
            }
        }
        if s.origin_window != s.current_window
            && let Some(origin_handle) = WindowRegistry::handle_for(cx, s.origin_window)
        {
            let _ = origin_handle.update(cx, |_, _, cx| cx.notify());
        }
    }

    /// Losslessly cancel an in-progress drag (Esc / unexpected capture loss),
    /// restoring the tab to its original window & slot if still alive.
    pub fn cancel_active(cx: &mut App) {
        let Some(s) = cx.default_global::<Self>().session.take() else {
            return;
        };
        if !s.synthetic_test {
            Self::queue_native_op(cx, NativeOp::ReleaseCapture);
        }
        if matches!(s.phase, DragPhase::PendingPress) {
            return;
        }

        if s.current_window == s.origin_window {
            // Restore original tab order in the source window, plus original bounds if single-tab.
            if let Some(origin_handle) = WindowRegistry::handle_for(cx, s.origin_window) {
                let _ = origin_handle.update(cx, |app, window, cx| {
                    if let Some(cur) = app.index_of_tab_id(s.tab_id)
                        && cur != s.origin_index
                    {
                        app.reorder_tab(cur, s.origin_index, cx);
                    }
                    if let Some(idx) = app.index_of_tab_id(s.tab_id) {
                        app.select_tab_by_index(idx, window, cx);
                    }
                    cx.notify();
                });
            }
            if s.origin_was_single_tab
                && let Some(hwnd) = WindowRegistry::hwnd_for(cx, s.origin_window)
            {
                if s.origin_was_maximized {
                    Self::queue_native_op(cx, NativeOp::Maximize(hwnd));
                } else if let Some(orig_rect) = s.origin_window_rect {
                    Self::queue_native_op(
                        cx,
                        NativeOp::MoveWindow {
                            hwnd,
                            x: orig_rect.left,
                            y: orig_rect.top,
                            raise_top: true,
                        },
                    );
                }
            }
            if let Some(extra) = s.created_detached_window
                && extra != s.origin_window
            {
                close_vacated_window_safely(extra, cx);
            }
            return;
        }

        // Tab is currently in another window; try to move it back to origin_window.
        if WindowRegistry::handle_for(cx, s.origin_window).is_some()
            && transfer_tab_between_windows(
                s.current_window,
                s.origin_window,
                s.tab_id,
                s.origin_index,
                cx,
            )
            .is_ok()
        {
            if let Some(origin_hwnd) = WindowRegistry::hwnd_for(cx, s.origin_window) {
                Self::queue_native_op(
                    cx,
                    NativeOp::SetVisible {
                        hwnd: origin_hwnd,
                        visible: true,
                    },
                );
                if s.origin_was_single_tab {
                    if s.origin_was_maximized {
                        Self::queue_native_op(cx, NativeOp::Maximize(origin_hwnd));
                    } else if let Some(orig_rect) = s.origin_window_rect {
                        Self::queue_native_op(
                            cx,
                            NativeOp::MoveWindow {
                                hwnd: origin_hwnd,
                                x: orig_rect.left,
                                y: orig_rect.top,
                                raise_top: true,
                            },
                        );
                    }
                }
                if !s.synthetic_test {
                    Self::queue_native_op(cx, NativeOp::ActivateHwnd(origin_hwnd));
                }
            }
            if let Some(origin_handle) = WindowRegistry::handle_for(cx, s.origin_window) {
                let _ = origin_handle.update(cx, |app, window, cx| {
                    if let Some(idx) = app.index_of_tab_id(s.tab_id) {
                        app.select_tab_by_index(idx, window, cx);
                    }
                    app.editor.read(cx).focus_handle(cx).focus(window, cx);
                    cx.notify();
                });
            }
            // Close any synthetic detached window we spawned during this cancelled drag.
            if let Some(extra) = s.created_detached_window
                && extra != s.origin_window
            {
                close_vacated_window_safely(extra, cx);
            }
            if let Some(cur_handle) = WindowRegistry::handle_for(cx, s.current_window) {
                let _ = cur_handle.update(cx, |_, _, cx| cx.notify());
            }
            return;
        }

        // Origin window no longer exists: keep the tab safely alive in its current window
        // and clean up any hidden vacated window so no zombie hidden window leaks.
        let cur_owns_tab = WindowRegistry::handle_for(cx, s.current_window)
            .and_then(|h| {
                h.read_with(cx, |app, _| app.index_of_tab_id(s.tab_id).is_some())
                    .ok()
            })
            .unwrap_or(false);
        if cur_owns_tab {
            if let Some(vacated) = s.hidden_vacated_window
                && vacated != s.current_window
            {
                close_vacated_window_safely(vacated, cx);
            }
            if let Some(extra) = s.created_detached_window
                && extra != s.current_window
                && Some(extra) != s.hidden_vacated_window
            {
                close_vacated_window_safely(extra, cx);
            }
        }
        if let Some(cur_handle) = WindowRegistry::handle_for(cx, s.current_window) {
            let hwnd = WindowRegistry::hwnd_for(cx, s.current_window);
            let _ = cur_handle.update(cx, |_, _, cx| {
                cx.notify();
            });
            if !s.synthetic_test
                && let Some(h) = hwnd
            {
                Self::queue_native_op(cx, NativeOp::ActivateHwnd(h));
            }
        }
    }
}

/// Safely close a window whose sole tab has already been transferred elsewhere.
/// Never prompts for unsaved changes and never discards transferred drafts.
fn close_vacated_window_safely(window_id: WindowId, cx: &mut App) {
    let Some(handle) = WindowRegistry::handle_for(cx, window_id) else {
        return;
    };
    let _ = handle.update(cx, |app, window, cx| {
        if !app.vacated_for_drag {
            return;
        }
        app.cancel_index();
        app.cancel_export();
        app.detach_workspace(cx);
        // Do NOT call `app.recovery.clear()` in case any lease wasn't already removed;
        // the moved tab's live draft was already taken via `take_live_draft`.
        window.remove_window();
    });
}

/// Four-stage atomic cross-window tab transfer with rollback on failure:
/// Prepare -> Reserve -> Extract & Commit -> Finalize/Rollback.
pub(crate) fn transfer_tab_between_windows(
    src_win: WindowId,
    dst_win: WindowId,
    tab_id: TabId,
    insert_index: usize,
    cx: &mut App,
) -> Result<(), &'static str> {
    if src_win == dst_win {
        return Err("source and destination windows are identical");
    }
    let src_handle = WindowRegistry::handle_for(cx, src_win).ok_or("source window missing")?;
    let dst_handle = WindowRegistry::handle_for(cx, dst_win).ok_or("destination window missing")?;

    // Stage 1: Prepare & verify source/destination eligibility before mutating either window.
    let src_path = src_handle
        .read_with(cx, |app, _| {
            if app.busy || app.is_tab_saving(tab_id) {
                return Err("source window or tab busy");
            }
            if app.index_of_tab_id(tab_id).is_none() {
                return Err("tab not found in source window");
            }
            Ok(app.path_of_tab_id(tab_id))
        })
        .map_err(|_| "source window read failed")??;

    let dst_ok = dst_handle
        .read_with(cx, |app, _| {
            if app.busy {
                return Err("destination window busy");
            }
            if let Some(ref p) = src_path
                && !app.vacated_for_drag
                && app.has_open_path(p)
            {
                return Err("destination window already holds this file");
            }
            Ok(())
        })
        .map_err(|_| "destination window read failed")?;
    dst_ok?;

    // Stage 2: Extract DetachedTab from source (preserving undo, selection, scroll, draft lease).
    let (payload, orig_idx) = src_handle
        .update(cx, |app, window, cx| {
            let idx = app.index_of_tab_id(tab_id)?;
            let detached = app.extract_tab_for_migration(tab_id, window, cx)?;
            Some((detached, idx))
        })
        .map_err(|_| "source window update failed")?
        .ok_or("failed to extract tab from source")?;

    // Stage 3: Commit insertion into destination window; rollback to source if destination rejects.
    let mut payload_box = Some(payload);
    let inserted = dst_handle
        .update(cx, |app, window, cx| {
            let detached = payload_box.take().expect("payload present");
            app.insert_migrated_tab(detached, insert_index, window, cx);
            true
        })
        .unwrap_or(false);

    if !inserted {
        // Lossless rollback: restore the extracted payload right back into source window.
        if let Some(detached) = payload_box.take() {
            let _ = src_handle.update(cx, |app, window, cx| {
                app.insert_migrated_tab(detached, orig_idx, window, cx);
            });
        }
        return Err("destination window closed during commit; rolled back");
    }

    Ok(())
}

fn find_snap_target(
    cursor: ScreenPoint,
    drag_win: WindowId,
    drag_hwnd: isize,
    hidden_vacated: Option<WindowId>,
    tab_id: TabId,
    cx: &App,
) -> Option<(WindowId, isize, usize)> {
    let dragged_path = WindowRegistry::handle_for(cx, drag_win)
        .and_then(|h| h.read_with(cx, |app, _| app.path_of_tab_id(tab_id)).ok())
        .flatten();

    let mut ignore_hwnds = vec![drag_hwnd];
    if let Some(hidden_id) = hidden_vacated
        && let Some(h) = WindowRegistry::hwnd_for(cx, hidden_id)
    {
        ignore_hwnds.push(h);
    }

    let mut candidates = Vec::new();
    let mut by_hwnd = std::collections::HashMap::new();
    for (id, handle, hwnd) in WindowRegistry::all_windows_with_hwnd(cx) {
        if id == drag_win || Some(id) == hidden_vacated {
            continue;
        }
        let eligible = handle
            .read_with(cx, |app, _| {
                !app.busy
                    && !app.vacated_for_drag
                    && dragged_path
                        .as_deref()
                        .is_none_or(|p| !app.has_open_path(p))
            })
            .unwrap_or(false);
        if eligible {
            candidates.push(hwnd);
            by_hwnd.insert(hwnd, (id, handle));
        }
    }
    if candidates.is_empty() {
        return None;
    }

    let top_hwnd = window_drag::topmost_candidate_at_point(cursor, &ignore_hwnds, &candidates)?;
    let (target_id, target_handle) = *by_hwnd.get(&top_hwnd)?;
    let geom = window_drag::window_geometry(top_hwnd)?;
    let (cx_log, cy_log) = geom.screen_to_client_logical(cursor);

    let (bar_rect, tab_spans) = target_handle
        .read_with(cx, |app, _| {
            let layout = app.tab_bar_layout.borrow();
            (layout.bar_rect_f32(), layout.tab_spans())
        })
        .ok()?;
    let bar_rect = bar_rect.unwrap_or((
        0.0,
        30.0,
        geom.client_width as f32 / geom.scale_factor(),
        63.0,
    ));
    if !is_in_snap_zone(bar_rect, (cx_log, cy_log)) {
        return None;
    }
    let insert_slot = compute_snap_insert_index(&tab_spans, cx_log);
    Some((target_id, top_hwnd, insert_slot))
}

fn compute_window_position_under_cursor(
    hwnd: isize,
    cursor: ScreenPoint,
    grab_in_tab_x: f32,
    grab_in_tab_y: f32,
) -> Option<(i32, i32)> {
    let geom = window_drag::window_geometry(hwnd)?;
    let scale = geom.scale_factor();
    let desired_client_x =
        cursor.x - ((DETACHED_FIRST_TAB_ORIGIN_X + grab_in_tab_x) * scale).round() as i32;
    let desired_client_y =
        cursor.y - ((DETACHED_FIRST_TAB_ORIGIN_Y + grab_in_tab_y) * scale).round() as i32;
    let raw_x = desired_client_x - geom.frame_offset_x();
    let raw_y = desired_client_y - geom.frame_offset_y();

    let (final_x, final_y) = if let Some(work) = window_drag::monitor_work_area_at(cursor) {
        window_drag::clamp_window_position(
            raw_x,
            raw_y,
            geom.window_rect.width(),
            geom.window_rect.height(),
            work,
        )
    } else {
        (raw_x, raw_y)
    };
    Some((final_x, final_y))
}

// --- Pure geometry & hysteresis decision functions (unit-tested independently) ---

/// Compute the target slot index for horizontal in-bar reordering with a
/// dead-zone hysteresis band around each neighbor's midpoint to eliminate flicker.
pub(crate) fn compute_reorder_target_index(
    tab_spans: &[(TabId, f32, f32)],
    current_index: usize,
    dragged_center_x: f32,
    hysteresis_ratio: f32,
) -> usize {
    if tab_spans.len() <= 1 || current_index >= tab_spans.len() {
        return current_index.min(tab_spans.len().saturating_sub(1));
    }
    let ratio = hysteresis_ratio.clamp(0.0, 0.45);
    let mut target = current_index;

    // Walk rightward past neighbors whose center + hysteresis threshold we crossed.
    while target + 1 < tab_spans.len() {
        let (_, left, width) = tab_spans[target + 1];
        let threshold = left + width * (0.5 + ratio);
        if dragged_center_x > threshold {
            target += 1;
        } else {
            break;
        }
    }
    if target != current_index {
        return target;
    }

    // Walk leftward past neighbors whose center - hysteresis threshold we crossed.
    while target > 0 {
        let (_, left, width) = tab_spans[target - 1];
        let threshold = left + width * (0.5 - ratio);
        if dragged_center_x < threshold {
            target -= 1;
        } else {
            break;
        }
    }
    target
}

pub(crate) fn should_tear_off(
    bar_rect: (f32, f32, f32, f32),
    cursor_client: (f32, f32),
    recently_snapped: bool,
) -> bool {
    let (left, top, right, bottom) = bar_rect;
    let (cx, cy) = cursor_client;
    let v_thresh = if recently_snapped {
        SNAP_EXIT_VERTICAL_PX
    } else {
        TEAR_OFF_VERTICAL_PX
    };
    let h_thresh = if recently_snapped {
        SNAP_EXIT_HORIZONTAL_PX
    } else {
        TEAR_OFF_HORIZONTAL_PX
    };
    cy < top - v_thresh || cy > bottom + v_thresh || cx < left - h_thresh || cx > right + h_thresh
}

pub(crate) fn is_in_snap_zone(bar_rect: (f32, f32, f32, f32), cursor_client: (f32, f32)) -> bool {
    let (left, top, right, bottom) = bar_rect;
    let (cx, cy) = cursor_client;
    cx >= left - SNAP_ENTER_HORIZONTAL_PX
        && cx <= right + SNAP_ENTER_HORIZONTAL_PX
        && cy >= top - SNAP_ENTER_TOP_PX
        && cy <= bottom + SNAP_ENTER_BOTTOM_PX
}

pub(crate) fn compute_snap_insert_index(
    tab_spans: &[(TabId, f32, f32)],
    cursor_client_x: f32,
) -> usize {
    for (idx, &(_, left, width)) in tab_spans.iter().enumerate() {
        if cursor_client_x < left + width * 0.5 {
            return idx;
        }
    }
    tab_spans.len()
}

pub(crate) fn compute_edge_autoscroll_delta(
    scroll_left: f32,
    scroll_right: f32,
    cursor_x: f32,
) -> f32 {
    if scroll_right - scroll_left <= EDGE_AUTOSCROLL_ZONE_PX * 2.0 {
        return 0.0;
    }
    if cursor_x < scroll_left + EDGE_AUTOSCROLL_ZONE_PX {
        let ratio = ((scroll_left + EDGE_AUTOSCROLL_ZONE_PX - cursor_x) / EDGE_AUTOSCROLL_ZONE_PX)
            .clamp(0.0, 1.0);
        4.0 + 14.0 * ratio * ratio
    } else if cursor_x > scroll_right - EDGE_AUTOSCROLL_ZONE_PX {
        let ratio = ((cursor_x - (scroll_right - EDGE_AUTOSCROLL_ZONE_PX))
            / EDGE_AUTOSCROLL_ZONE_PX)
            .clamp(0.0, 1.0);
        -(4.0 + 14.0 * ratio * ratio)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_hysteresis_prevents_midpoint_oscillation() {
        let spans = vec![
            (TabId(1), 0.0, 120.0),
            (TabId(2), 124.0, 120.0),
            (TabId(3), 248.0, 120.0),
        ];
        // Tab 0 dragged right: midpoint of Tab 1 is 184; threshold with 0.18 hysteresis is 205.6.
        assert_eq!(
            compute_reorder_target_index(&spans, 0, 190.0, REORDER_HYSTERESIS_RATIO),
            0,
            "crossing midpoint slightly must stay stable inside hysteresis band"
        );
        assert_eq!(
            compute_reorder_target_index(&spans, 0, 210.0, REORDER_HYSTERESIS_RATIO),
            1,
            "crossing past hysteresis swaps cleanly"
        );
        // Dragging further across Tab 2 (midpoint 308, threshold 329.6) jumps straight to index 2.
        assert_eq!(
            compute_reorder_target_index(&spans, 0, 340.0, REORDER_HYSTERESIS_RATIO),
            2
        );
        // Dragging Tab 2 left: midpoint of Tab 1 is 184, leftward threshold = 124 + 120*(0.32) = 162.4.
        assert_eq!(
            compute_reorder_target_index(&spans, 2, 175.0, REORDER_HYSTERESIS_RATIO),
            2
        );
        assert_eq!(
            compute_reorder_target_index(&spans, 2, 155.0, REORDER_HYSTERESIS_RATIO),
            1
        );
    }

    #[test]
    fn tear_off_and_snap_hysteresis_prevent_edge_flicker() {
        let bar = (0.0, 30.0, 900.0, 63.0);
        // Short accidental vertical jitter stays in bar.
        assert!(!should_tear_off(bar, (200.0, 80.0), false));
        // Clear downward pull (> 63 + 34 = 97) tears off.
        assert!(should_tear_off(bar, (200.0, 102.0), false));
        // Just snapped into target bar: 102 is still within SNAP_EXIT_VERTICAL_PX (63+44=107), no flicker.
        assert!(!should_tear_off(bar, (200.0, 102.0), true));
        assert!(should_tear_off(bar, (200.0, 112.0), true));

        // Snap enter zone accepts near-bar approaches and rejects far drops.
        assert!(is_in_snap_zone(bar, (200.0, 15.0)));
        assert!(is_in_snap_zone(bar, (200.0, 85.0)));
        assert!(!is_in_snap_zone(bar, (200.0, 120.0)));
    }

    #[test]
    fn snap_insert_index_targets_left_middle_and_right_slots() {
        let spans = vec![
            (TabId(1), 10.0, 100.0),  // center 60
            (TabId(2), 114.0, 100.0), // center 164
            (TabId(3), 218.0, 100.0), // center 268
        ];
        assert_eq!(compute_snap_insert_index(&spans, 20.0), 0);
        assert_eq!(compute_snap_insert_index(&spans, 100.0), 1);
        assert_eq!(compute_snap_insert_index(&spans, 200.0), 2);
        assert_eq!(compute_snap_insert_index(&spans, 400.0), 3);
    }

    #[test]
    fn edge_autoscroll_accelerates_near_strip_edges_only() {
        assert_eq!(compute_edge_autoscroll_delta(0.0, 600.0, 300.0), 0.0);
        assert!(compute_edge_autoscroll_delta(0.0, 600.0, 5.0) > 10.0);
        assert!(compute_edge_autoscroll_delta(0.0, 600.0, 595.0) < -10.0);
    }
}
