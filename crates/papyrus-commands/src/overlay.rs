#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayId {
    TopMenu,
    ContextMenu,
    TableToolbar,
    FloatingToolbar,
    ZoomHint,
    WordCountPopover,
    SearchDrawer,
    QuickOpen,
    InsertTableModal,
    PreferencesModal,
    UnsavedCloseModal,
    ProgressModal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayGroup {
    Menu,
    Popover,
    Drawer,
    Modal,
    Toast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAnchor {
    Viewport,
    DocumentAnchored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayEntry {
    pub id: OverlayId,
    pub group: OverlayGroup,
    pub anchor: OverlayAnchor,
    pub dismiss_on_outside_click: bool,
    pub blocks_background_editing: bool,
}

/// Stack-based overlay and modal coordinator:
/// - Maintains z-order stack (top of stack is highest).
/// - Enforces mutual exclusion within `Menu` / `Popover` groups.
/// - Esc closes only the topmost overlay.
/// - Scroll/zoom/resize/tab-switch dismisses `DocumentAnchored` overlays.
/// - Any active `Modal` blocks background editor input.
#[derive(Debug, Default, Clone)]
pub struct OverlayManager {
    stack: Vec<OverlayEntry>,
}

impl OverlayManager {
    pub fn new() -> Self {
        Self { stack: Vec::new() }
    }

    pub fn open(&mut self, entry: OverlayEntry) {
        if matches!(entry.group, OverlayGroup::Menu | OverlayGroup::Popover) {
            self.stack.retain(|e| e.group != entry.group);
        }
        self.stack.retain(|e| e.id != entry.id);
        self.stack.push(entry);
    }

    pub fn close(&mut self, id: OverlayId) -> bool {
        let len = self.stack.len();
        self.stack.retain(|e| e.id != id);
        self.stack.len() != len
    }

    pub fn on_escape(&mut self) -> Option<OverlayId> {
        self.stack.pop().map(|e| e.id)
    }

    pub fn on_outside_click(&mut self) -> Vec<OverlayId> {
        let mut closed = Vec::new();
        while let Some(top) = self.stack.last() {
            if top.dismiss_on_outside_click {
                closed.push(self.stack.pop().unwrap().id);
            } else {
                break;
            }
        }
        closed
    }

    pub fn on_viewport_changed(&mut self) -> Vec<OverlayId> {
        let mut closed = Vec::new();
        self.stack.retain(|e| {
            if e.anchor == OverlayAnchor::DocumentAnchored {
                closed.push(e.id);
                false
            } else {
                true
            }
        });
        closed
    }

    pub fn is_open(&self, id: OverlayId) -> bool {
        self.stack.iter().any(|e| e.id == id)
    }

    pub fn blocks_background_editing(&self) -> bool {
        self.stack.iter().any(|e| e.blocks_background_editing)
    }

    pub fn top(&self) -> Option<OverlayId> {
        self.stack.last().map(|e| e.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_closes_topmost_only_and_modal_blocks_editing() {
        let mut mgr = OverlayManager::new();
        mgr.open(OverlayEntry {
            id: OverlayId::SearchDrawer,
            group: OverlayGroup::Drawer,
            anchor: OverlayAnchor::Viewport,
            dismiss_on_outside_click: false,
            blocks_background_editing: false,
        });
        assert!(!mgr.blocks_background_editing());

        mgr.open(OverlayEntry {
            id: OverlayId::UnsavedCloseModal,
            group: OverlayGroup::Modal,
            anchor: OverlayAnchor::Viewport,
            dismiss_on_outside_click: false,
            blocks_background_editing: true,
        });
        assert!(mgr.blocks_background_editing());
        assert_eq!(mgr.on_escape(), Some(OverlayId::UnsavedCloseModal));
        assert!(!mgr.blocks_background_editing());
        assert!(mgr.is_open(OverlayId::SearchDrawer));
    }

    #[test]
    fn menu_group_is_mutually_exclusive_and_scroll_closes_anchored() {
        let mut mgr = OverlayManager::new();
        mgr.open(OverlayEntry {
            id: OverlayId::TopMenu,
            group: OverlayGroup::Menu,
            anchor: OverlayAnchor::Viewport,
            dismiss_on_outside_click: true,
            blocks_background_editing: false,
        });
        mgr.open(OverlayEntry {
            id: OverlayId::ContextMenu,
            group: OverlayGroup::Menu,
            anchor: OverlayAnchor::DocumentAnchored,
            dismiss_on_outside_click: true,
            blocks_background_editing: false,
        });
        assert!(!mgr.is_open(OverlayId::TopMenu));
        assert!(mgr.is_open(OverlayId::ContextMenu));

        let closed = mgr.on_viewport_changed();
        assert_eq!(closed, vec![OverlayId::ContextMenu]);
        assert!(mgr.top().is_none());
    }
}
