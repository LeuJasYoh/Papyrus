//! The top menu shares command choices with preferences and the palette.
use super::Papyrus;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px, rgb};
use papyrus_commands::{Catalog as Messages, MenuGroup, MsgKey, ThemeAction};

#[derive(Default)]
pub(super) struct Navigation {
    keys: Option<gpui::Subscription>,
    parent: Option<usize>,
    expanded: bool,
    child: Option<usize>,
    root_scroll: gpui::ScrollHandle,
    scroll: gpui::ScrollHandle,
}

struct Item {
    label: String,
    checked: bool,
    paper_for: Option<String>,
    action: Option<ThemeAction>,
    children: Vec<Item>,
}

impl Item {
    fn leaf((action, label, checked): (ThemeAction, String, bool)) -> Self {
        Self {
            label,
            checked,
            paper_for: None,
            action: Some(action),
            children: vec![],
        }
    }
    fn enabled(&self, current: &str) -> bool {
        self.paper_for.as_deref().is_none_or(|id| id == current)
    }

    fn branch(label: &str, children: Vec<Item>) -> Self {
        Self {
            label: label.into(),
            checked: children.iter().any(|i| i.checked),
            paper_for: None,
            action: None,
            children,
        }
    }
}

impl Papyrus {
    fn theme_tree(&self) -> Vec<Item> {
        let msg = |key| Messages::raw(self.lang(), key);
        let [themes, modes, mut paper, tools] = self.theme_choices();
        let mut roots = Vec::new();
        let mut tex = Vec::new();
        let mut users = Vec::new();
        let mut vellum = Vec::new();
        const TEX_FAMILY: &str = "Papyrus TeX";
        let mut vellum_info = None;
        for (action, title, active) in themes {
            let ThemeAction::SelectTheme(id) = &action else {
                unreachable!()
            };
            let Some(pack) = self.themes.get(id) else {
                continue;
            };
            if pack.builtin && id == "github" {
                roots.push(Item::leaf((action, title, active)));
            } else if pack.builtin && papyrus_theme::ThemeId::from_id(id).is_some() {
                let short = title.strip_prefix(TEX_FAMILY).unwrap_or(&title).trim();
                tex.push(Item::leaf((action, short.into(), active)));
            } else {
                let builtin = pack.builtin;
                if builtin {
                    vellum_info = Some((id.clone(), title.clone()));
                }
                let target = if builtin { &mut vellum } else { &mut users };
                if pack.file.modes.light.is_some() && pack.file.modes.dark.is_some() {
                    for (cmd, mut caption, selected) in modes.clone() {
                        let ThemeAction::DocumentMode(mode) = cmd else {
                            unreachable!()
                        };
                        if mode == papyrus_config::DocumentMode::FollowShell {
                            let dark = self.dark_window;
                            let resolved = msg(if dark {
                                MsgKey::ThemeDark
                            } else {
                                MsgKey::ThemeLight
                            });
                            caption = format!("{caption} ({resolved})");
                        }
                        if !builtin {
                            caption = format!("{caption} · {title}");
                        }
                        target.push(Item::leaf((
                            ThemeAction::SelectVariant(id.clone(), mode),
                            caption,
                            active && selected,
                        )));
                    }
                } else {
                    target.push(Item::leaf((action, title, active)));
                }
            }
        }
        // Keep the existing order in preferences, but lead with inheritance here.
        if let Some(index) = paper
            .iter()
            .position(|(cmd, _, _)| matches!(cmd, ThemeAction::ResetPaper))
        {
            let mut inherit = paper.remove(index);
            inherit.1 = msg(MsgKey::PaperDefault).into();
            paper.insert(0, inherit);
        }
        // Paper commands operate on the current theme only. Keep the owner in
        // the rendered choice so even an intervening window update is safe.
        let append_paper = |items: &mut Vec<Item>, owner: &str| {
            let active = self.active_theme.id == owner;
            for (action, name, checked) in paper.iter().cloned() {
                let label = format!("{} · {name}", msg(MsgKey::ThemePaper));
                let mut child = Item::leaf((action, label, active && checked));
                child.paper_for = Some(owner.to_owned());
                items.push(child);
            }
        };
        if !tex.is_empty() {
            roots.push(Item::branch(TEX_FAMILY, tex));
        }
        if let Some((id, name)) = vellum_info {
            append_paper(&mut vellum, &id);
            roots.push(Item::branch(&name, vellum));
        }
        if users.iter().any(|item| item.checked) {
            append_paper(&mut users, &self.active_theme.id);
        }
        if !users.is_empty() {
            roots.push(Item::branch(msg(MsgKey::UserThemes), users));
        }
        roots.extend(tools.into_iter().map(Item::leaf));
        roots
    }

    fn theme_pick(&mut self, item: &Item, w: &mut Window, cx: &mut Context<Self>) {
        if !item.enabled(&self.active_theme.id) {
            return;
        }
        if let Some(action) = &item.action {
            self.close_menus(cx);
            self.dispatch_theme(action.clone(), w, cx);
        } else {
            self.theme_menu.expanded = true;
            self.theme_menu.child = Some(0);
            self.theme_menu.scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    // GPUI resolves editor actions before raw key listeners. Intercept only while
    // this window owns the open menu, leaving its editor and IME focus intact.
    pub(super) fn watch_theme_menu(&mut self, w: &Window, cx: &mut Context<Self>) {
        if self.open_menu != Some(MenuGroup::Themes) || self.theme_menu.keys.is_some() {
            return;
        }
        let id = w.window_handle();
        let view = cx.weak_entity();
        self.theme_menu.keys = Some(cx.intercept_keystrokes(move |ev, w, c| {
            if w.window_handle() == id {
                let _ = view.update(c, |app, c| app.theme_menu_key(ev, w, c));
            }
        }));
    }

    fn theme_menu_key(
        &mut self,
        ev: &gpui::KeystrokeEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_menu != Some(MenuGroup::Themes) {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if ev.keystroke.modifiers.number_of_modifiers() > 0 {
            return;
        }
        cx.stop_propagation();
        w.prevent_default();
        if !matches!(
            key,
            "up" | "down" | "left" | "right" | "enter" | "escape" | "space"
        ) {
            return;
        }
        let items = self.theme_tree();
        let nav = &mut self.theme_menu;
        let parent = nav.parent.unwrap_or(0).min(items.len() - 1);
        let row = &items[parent];
        let inside = nav.expanded && !row.children.is_empty();
        match key {
            "escape" | "left" if inside => {
                nav.expanded = false;
                nav.child = None;
            }
            "escape" | "left" => self.close_menus(cx),
            "up" | "down" => {
                let (cursor, len) = if inside {
                    let count = row
                        .children
                        .iter()
                        .take_while(|i| i.enabled(&self.active_theme.id))
                        .count();
                    (&mut nav.child, count)
                } else {
                    (&mut nav.parent, items.len())
                };
                let next = match (*cursor, key) {
                    (None, "down") => 0,
                    (None, _) => len - 1,
                    (Some(i), "down") => (i + 1) % len,
                    (Some(i), _) => (i + len - 1) % len,
                };
                *cursor = Some(next);
                if inside {
                    nav.scroll.scroll_to_item(next);
                } else {
                    nav.root_scroll.scroll_to_item(next);
                }
            }
            "right" if row.children.is_empty() || (inside && nav.child.is_some()) => return,
            _ => {
                nav.parent = Some(parent);
                let choice = if inside && key != "right" {
                    &row.children[nav.child.unwrap_or(0).min(row.children.len() - 1)]
                } else {
                    row
                };
                self.theme_pick(choice, w, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn theme_popup(
        &self,
        x: f32,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.theme_tree();
        let state = &self.theme_menu;
        let theme = &self.active_theme;
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let hover = rgb(theme.active_item_bg.to_u32_rgb());
        let ink = rgb(theme.active_item_fg.to_u32_rgb());
        let max_h = (height - 38.).max(32.);
        let root_w = 196_f32.min(((width - 8.) * 0.45).max(1.));
        let child_w = 268_f32.min((width - root_w - 8.).max(1.));
        let left = if x + root_w + child_w <= width - 4. || x >= child_w + 4. {
            x.min(width - root_w - 4.)
        } else {
            width - root_w - child_w - 4.
        }
        .max(4.);
        let child_x = if left + root_w + child_w <= width - 4. {
            left + root_w - 1.
        } else {
            left - child_w + 1.
        };
        let panel = |id: &'static str, x, y, w| {
            div()
                .id(id)
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .max_h(px(max_h))
                .overflow_y_scroll()
                .py(px(4.))
                .bg(bg)
                .border_1()
                .border_color(border)
                .rounded_md()
                .shadow_md()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, c| c.stop_propagation())
        };
        let render = |i: usize, item: &Item, sub: bool| {
            let enabled = item.enabled(&self.active_theme.id);
            let selected = enabled && (if sub { state.child } else { state.parent } == Some(i));
            let branch = !item.children.is_empty();
            let tool = matches!(item.action, Some(ThemeAction::RescanThemes));
            let label = item.label.clone();
            let start_paper = matches!(item.action, Some(ThemeAction::ResetPaper));
            let paper_owner = item.paper_for.clone();
            div()
                .id((if sub { "theme-sub" } else { "theme-parent" }, i))
                .flex()
                .items_center()
                .flex_none()
                .h(px(31.))
                .px_2()
                .gap_1()
                .text_sm()
                .when(enabled, |d| d.cursor_pointer())
                .text_color(if enabled { fg } else { muted })
                .when(selected, |d| d.bg(hover).text_color(ink))
                .when(tool || start_paper, |d| d.border_t_1().border_color(border))
                .child(div().w(px(16.)).child(if item.checked { "✓" } else { "" }))
                .child(div().flex_1().truncate().child(SharedString::from(label)))
                .when(branch, |d| d.child(super::menu_ui::submenu_arrow()))
                .on_mouse_move(cx.listener(move |this, _, _, c| {
                    if !enabled {
                        return;
                    }
                    let nav = &mut this.theme_menu;
                    if sub {
                        if nav.child == Some(i) {
                            return;
                        }
                        nav.child = Some(i);
                    } else {
                        if nav.parent == Some(i) && nav.expanded == branch {
                            return;
                        }
                        nav.parent = Some(i);
                        nav.expanded = branch;
                        nav.child = None;
                        nav.scroll.scroll_to_item(0);
                    }
                    c.notify();
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, w, c| {
                        c.stop_propagation();
                        if !enabled
                            || paper_owner
                                .as_ref()
                                .is_some_and(|id| id != &this.active_theme.id)
                        {
                            return;
                        }
                        let tree = this.theme_tree();
                        let nav = &mut this.theme_menu;
                        let choice = if sub {
                            nav.parent
                                .and_then(|p| tree.get(p))
                                .and_then(|p| p.children.get(i))
                        } else {
                            nav.parent = Some(i);
                            tree.get(i)
                        };
                        if let Some(entry) = choice {
                            this.theme_pick(entry, w, c);
                        }
                    }),
                )
        };
        let mut overlay = div()
            .id("menu-backdrop")
            .key_context("PapyrusMenuOpen")
            .absolute()
            .left_0()
            .right_0()
            .top(px(30.))
            .bottom_0()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, c| this.close_menus(c)),
            )
            .child(
                panel("theme-list", left, 0., root_w)
                    .track_scroll(&state.root_scroll)
                    .children(rows.iter().enumerate().map(|(i, r)| render(i, r, false))),
            );
        if let Some(index) = state.parent.filter(|_| state.expanded)
            && let Some(parent) = rows.get(index).filter(|it| !it.children.is_empty())
        {
            let h = parent.children.len() as f32 * 31. + 10.;
            let y = (index as f32 * 31. + f32::from(state.root_scroll.offset().y))
                .clamp(0., (max_h - h).max(0.));
            overlay = overlay.child(
                panel("theme-options", child_x, y, child_w)
                    .track_scroll(&state.scroll)
                    .children(
                        parent
                            .children
                            .iter()
                            .enumerate()
                            .map(|(i, r)| render(i, r, true)),
                    ),
            );
        }
        overlay.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use papyrus_config::DocumentMode;
    use papyrus_theme::Pattern;

    #[gpui::test]
    fn keyboard_drill_down_does_not_send_enter_to_the_editor(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|w, cx| {
                view.update(cx, |app, c| {
                    app.toggle_menu(MenuGroup::Themes, c);
                    app.watch_theme_menu(w, c);
                })
            });
        };
        let original = cx.update(|_, c| view.read(c).editor.read(c).document.content_id());
        open(cx);
        cx.simulate_keystrokes("down down right down enter");
        cx.update(|_, c| {
            let app = view.read(c);
            assert_eq!(app.open_menu, None);
            assert_eq!(app.editor.read(c).document.content_id(), original);
            let tree = app.theme_tree();
            assert!(tree[1].checked && tree[1].children[1].checked);
        });
        open(cx);
        cx.simulate_keystrokes("down down right escape");
        cx.update(|_, c| {
            let app = view.read(c);
            assert_eq!(app.open_menu, Some(MenuGroup::Themes));
            assert!(!app.theme_menu.expanded);
        });
        cx.simulate_keystrokes("escape");
        cx.update(|_, c| {
            let app = view.read(c);
            assert_eq!(app.open_menu, None);
            assert!(app.theme_menu.keys.is_none());
            assert_eq!(app.editor.read(c).document.content_id(), original);
        });
    }

    #[gpui::test]
    fn menu_variants_are_exclusive_and_paper_overrides_stay_local(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        cx.update(|w, cx| {
            view.update(cx, |app, c| {
                let original = app.editor.read(c).document.content_id();
                assert!(app.theme_tree().iter().all(|root| root.paper_for.is_none()
                    && root.children.iter().all(|item| item.children.is_empty())));
                let modes = app
                    .theme_tree()
                    .into_iter()
                    .find(|row| {
                        row.children
                            .iter()
                            .any(|x| matches!(x.action, Some(ThemeAction::SelectVariant(..))))
                    })
                    .unwrap();
                let id = match modes.children[0].action.as_ref().unwrap() {
                    ThemeAction::SelectVariant(id, _) => id.clone(),
                    _ => unreachable!(),
                };
                let legacy = app
                    .theme_tree()
                    .into_iter()
                    .find(|i| {
                        i.children.len() == 4
                            && matches!(i.children[0].action, Some(ThemeAction::SelectTheme(_)))
                    })
                    .unwrap();
                assert!(
                    legacy
                        .children
                        .iter()
                        .all(|r| !r.label.contains(&legacy.label))
                );
                app.dispatch_theme(ThemeAction::SelectTheme("github".into()), w, c);
                for (i, mode) in [
                    DocumentMode::FollowShell,
                    DocumentMode::Light,
                    DocumentMode::Dark,
                ]
                .into_iter()
                .enumerate()
                {
                    let rows = app.theme_tree();
                    let branch = rows.iter().find(|r| r.label == modes.label).unwrap();
                    assert!(!branch.checked && !branch.children.iter().any(|r| r.checked));
                    assert!(
                        branch.children[3..]
                            .iter()
                            .all(|r| !r.enabled(&app.active_theme.id))
                    );
                    let before = app.settings.paper_overrides.clone();
                    let old_id = app.active_theme.id.clone();
                    app.theme_pick(&branch.children[4], w, c);
                    assert_eq!(app.active_theme.id, old_id);
                    assert_eq!(app.settings.paper_overrides, before);
                    app.dispatch_theme(branch.children[i].action.clone().unwrap(), w, c);
                    assert_eq!(app.settings.document_mode, mode);
                    assert_eq!(app.active_theme.id, id);
                    assert_eq!(
                        app.active_theme.is_dark,
                        match mode {
                            DocumentMode::FollowShell => app.dark_window,
                            DocumentMode::Dark => true,
                            DocumentMode::Light => false,
                        }
                    );
                    let rows = app.theme_tree();
                    let selected = rows.iter().find(|r| r.label == modes.label).unwrap();
                    assert!(selected.checked && selected.children[i].checked);
                    assert_eq!(selected.children.len(), 7);
                    assert_eq!(
                        selected.children[..3].iter().filter(|r| r.checked).count(),
                        1
                    );
                    assert_eq!(
                        selected.children[3..].iter().filter(|r| r.checked).count(),
                        1
                    );
                    assert_eq!(rows.iter().filter(|r| r.checked).count(), 1);
                    for index in [4, 5, 6] {
                        app.theme_pick(&selected.children[index], w, c);
                        assert_eq!(app.active_theme.id, id);
                        assert_eq!(app.settings.document_mode, mode);
                        let menu = app.theme_tree();
                        let variant = menu.iter().find(|r| r.label == modes.label).unwrap();
                        assert!(variant.children[i].checked && variant.children[index].checked);
                        assert_eq!(variant.children.iter().filter(|r| r.checked).count(), 2);
                    }
                    app.dispatch_theme(legacy.children[0].action.clone().unwrap(), w, c);
                    assert!(!app.active_theme.is_dark);
                    assert_eq!(app.active_theme.paper.pattern, Pattern::Plain);
                }
                app.dispatch_theme(ThemeAction::SelectTheme(id.clone()), w, c);
                assert_eq!(app.active_theme.paper.pattern, Pattern::Ruled);
                let rows = app.theme_tree();
                let current = rows.iter().find(|r| r.label == modes.label).unwrap();
                let paper = &current.children[3..];
                assert_eq!(paper.len(), 4);
                assert_eq!(paper.iter().filter(|r| r.checked).count(), 1);
                assert!(paper[3].checked);
                assert!(matches!(paper[0].action, Some(ThemeAction::ResetPaper)));
                app.theme_pick(&paper[0], w, c);
                assert!(!app.settings.paper_overrides.contains_key(&id));
                assert_eq!(app.editor.read(c).document.content_id(), original);
            })
        });
    }
}
