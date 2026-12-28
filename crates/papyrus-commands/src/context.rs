use crate::command::{CommandCatalog, CommandId, CommandSpec, KeyContext, MenuGroup};
use papyrus_config::DialectOptions;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandContext {
    pub has_active_doc: bool,
    pub has_disk_path: bool,
    pub is_readonly: bool,
    pub is_dirty: bool,
    pub any_dirty: bool,
    pub source_mode: bool,
    pub ime_composing: bool,
    pub in_table: bool,
    pub in_code_block: bool,
    pub in_list: bool,
    pub in_task_list: bool,
    pub on_link: bool,
    pub on_image: bool,
    pub has_selection: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub has_last_export: bool,
    pub has_recent_files: bool,
    pub has_closed_files: bool,
    pub spell_check_available: bool,
    pub focus_mode: bool,
    pub typewriter_mode: bool,
    pub show_status_bar: bool,
    pub show_toolbar: bool,
    pub active_theme_id: String,
    pub dialect: DialectOptions,
}

impl Default for CommandContext {
    fn default() -> Self {
        Self {
            has_active_doc: true,
            has_disk_path: false,
            is_readonly: false,
            is_dirty: false,
            any_dirty: false,
            source_mode: false,
            ime_composing: false,
            in_table: false,
            in_code_block: false,
            in_list: false,
            in_task_list: false,
            on_link: false,
            on_image: false,
            has_selection: false,
            can_undo: false,
            can_redo: false,
            has_last_export: false,
            has_recent_files: false,
            has_closed_files: false,
            spell_check_available: true,
            focus_mode: false,
            typewriter_mode: false,
            show_status_bar: true,
            show_toolbar: false,
            active_theme_id: "papyrus-tex-fl".to_string(),
            dialect: DialectOptions::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandState {
    pub visible: bool,
    pub enabled: bool,
    pub checked: bool,
}

pub fn evaluate_command(id: CommandId, ctx: &CommandContext) -> CommandState {
    let visible = match id {
        CommandId::FormatInlineMath => ctx.dialect.enable_inline_math,
        CommandId::FormatHighlight => ctx.dialect.enable_highlight,
        CommandId::FormatSuperscript => ctx.dialect.enable_superscript,
        CommandId::FormatSubscript => ctx.dialect.enable_subscript,
        CommandId::ParagraphAlert => ctx.dialect.enable_alert,
        CommandId::FileReopenEncoding => ctx.has_disk_path,
        CommandId::EditSpellCheck => ctx.spell_check_available,
        _ => true,
    };

    if !visible {
        return CommandState {
            visible: false,
            enabled: false,
            checked: false,
        };
    }

    let editable = ctx.has_active_doc && !ctx.is_readonly;
    let preview_editable = editable && !ctx.source_mode && !ctx.ime_composing;

    let enabled = match id {
        CommandId::FileReloadFromDisk
        | CommandId::FileMoveTo
        | CommandId::FileOpenLocation
        | CommandId::FileRevealInSidebar
        | CommandId::FileDelete
        | CommandId::FileReopenEncoding => ctx.has_disk_path,

        CommandId::FileSave | CommandId::FileSaveAs | CommandId::FileSaveAsUtf8 => {
            ctx.has_active_doc
        }
        CommandId::FileSaveAll => ctx.any_dirty,
        CommandId::FileOpenRecent => ctx.has_recent_files,
        CommandId::FileReopenClosed => ctx.has_closed_files,
        CommandId::FileExportWithPrevious | CommandId::FileExportOverwriteWithPrevious => {
            ctx.has_active_doc && ctx.has_last_export
        }

        CommandId::EditUndo => editable && ctx.can_undo,
        CommandId::EditRedo => editable && ctx.can_redo,
        CommandId::EditCut
        | CommandId::EditPaste
        | CommandId::EditPasteAsPlain
        | CommandId::EditDelete => editable,
        CommandId::EditCopyImageContent => ctx.has_active_doc && ctx.on_image,

        CommandId::ParagraphTableAddRowAbove
        | CommandId::ParagraphTableAddRowBelow
        | CommandId::ParagraphTableAddColBefore
        | CommandId::ParagraphTableAddColAfter
        | CommandId::ParagraphTableMoveColLeft
        | CommandId::ParagraphTableMoveColRight
        | CommandId::ParagraphTableDeleteRow
        | CommandId::ParagraphTableDeleteCol
        | CommandId::ParagraphTableCopy
        | CommandId::ParagraphTablePrettify
        | CommandId::ParagraphTableDelete => preview_editable && ctx.in_table,

        CommandId::ParagraphCodeCopy
        | CommandId::ParagraphCodeIndentSelected
        | CommandId::ParagraphCodeIndentAll => preview_editable && ctx.in_code_block,

        CommandId::ParagraphTaskToggle
        | CommandId::ParagraphTaskComplete
        | CommandId::ParagraphTaskIncomplete => preview_editable && ctx.in_task_list,

        CommandId::ParagraphListIndent | CommandId::ParagraphListOutdent => {
            preview_editable && ctx.in_list
        }

        CommandId::FormatHyperlinkOpen | CommandId::FormatHyperlinkCopy => {
            ctx.has_active_doc && !ctx.source_mode && ctx.on_link
        }

        CommandId::FormatImageOpenLocation => ctx.has_active_doc && ctx.on_image,

        _ => {
            if let Some(spec) = CommandCatalog::spec(id) {
                match spec.group {
                    MenuGroup::Paragraph | MenuGroup::Format => preview_editable,
                    _ => true,
                }
            } else {
                true
            }
        }
    };

    let checked = match id {
        CommandId::ViewSourceMode => ctx.source_mode,
        CommandId::ViewFocusMode => ctx.focus_mode,
        CommandId::ViewTypewriterMode => ctx.typewriter_mode,
        CommandId::ViewStatusBar => ctx.show_status_bar,
        CommandId::ViewToolbar => ctx.show_toolbar,
        CommandId::ThemeSelectGithub => ctx.active_theme_id == "github",
        CommandId::ThemeSelectFl => ctx.active_theme_id == "papyrus-tex-fl",
        CommandId::ThemeSelectNl => ctx.active_theme_id == "papyrus-tex-nl",
        CommandId::ThemeSelectFd => ctx.active_theme_id == "papyrus-tex-fd",
        CommandId::ThemeSelectNd => ctx.active_theme_id == "papyrus-tex-nd",
        _ => false,
    };

    CommandState {
        visible,
        enabled,
        checked,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyConflict {
    pub key_context: KeyContext,
    pub normalized_shortcut: String,
    pub first: CommandId,
    pub second: CommandId,
}

/// Normalizes a US-ANSI Windows Shift+punctuation/digit shortcut the same way
/// GPUI Windows (`keyboard.rs`) produces shifted characters with `shift=false`.
pub fn normalize_windows_shift_shortcut(spec: &str) -> String {
    let lower = spec.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('-').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    let key = *parts.last().unwrap();
    let mods = &parts[..parts.len() - 1];
    let has_shift = mods.contains(&"shift");

    let shifted = if has_shift {
        match key {
            "=" => Some("+"),
            "-" => Some("_"),
            "[" => Some("{"),
            "]" => Some("}"),
            "`" => Some("~"),
            "0" => Some(")"),
            "1" => Some("!"),
            "2" => Some("@"),
            "3" => Some("#"),
            "5" => Some("%"),
            "9" => Some("("),
            _ => None,
        }
    } else {
        None
    };

    let mut out_mods: Vec<&str> = mods
        .iter()
        .copied()
        .filter(|&m| !(shifted.is_some() && m == "shift"))
        .collect();
    out_mods.sort_unstable();
    let final_key = shifted.unwrap_or(key);
    if out_mods.is_empty() {
        final_key.to_string()
    } else {
        format!("{}-{final_key}", out_mods.join("-"))
    }
}

pub struct KeyConflictDetector;

impl KeyConflictDetector {
    pub fn detect(specs: &[CommandSpec]) -> Vec<KeyConflict> {
        let mut seen: BTreeMap<(KeyContext, String), CommandId> = BTreeMap::new();
        let mut conflicts = Vec::new();
        for spec in specs {
            if let Some(shortcut) = spec.default_shortcut {
                let norm = normalize_windows_shift_shortcut(shortcut);
                let key = (spec.key_context, norm.clone());
                if let Some(&first) = seen.get(&key) {
                    conflicts.push(KeyConflict {
                        key_context: spec.key_context,
                        normalized_shortcut: norm,
                        first,
                        second: spec.id,
                    });
                } else {
                    seen.insert(key, spec.id);
                }
            }
        }
        conflicts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_has_zero_key_conflicts() {
        let conflicts = KeyConflictDetector::detect(CommandCatalog::all());
        assert!(conflicts.is_empty(), "key conflicts found: {conflicts:?}");
    }

    #[test]
    fn ordered_and_unordered_list_shortcuts_normalize_on_windows() {
        let ol = CommandCatalog::spec(CommandId::ParagraphOrderedList).unwrap();
        let ul = CommandCatalog::spec(CommandId::ParagraphUnorderedList).unwrap();
        assert_eq!(ol.default_shortcut, Some("ctrl-shift-["));
        assert_eq!(ul.default_shortcut, Some("ctrl-shift-]"));
        assert_eq!(normalize_windows_shift_shortcut("ctrl-shift-["), "ctrl-{");
        assert_eq!(normalize_windows_shift_shortcut("ctrl-shift-]"), "ctrl-}");
    }

    #[test]
    fn ctrl_backslash_belongs_to_format_clear() {
        let clear = CommandCatalog::spec(CommandId::FormatClear).unwrap();
        assert_eq!(clear.default_shortcut, Some("ctrl-\\"));
    }

    #[test]
    fn dialect_toggles_hide_disabled_format_items() {
        let mut ctx = CommandContext::default();
        assert!(!evaluate_command(CommandId::FormatHighlight, &ctx).visible);
        assert!(!evaluate_command(CommandId::FormatSuperscript, &ctx).visible);
        assert!(!evaluate_command(CommandId::FormatSubscript, &ctx).visible);
        assert!(evaluate_command(CommandId::FormatInlineMath, &ctx).visible);
        assert!(evaluate_command(CommandId::ParagraphAlert, &ctx).visible);

        ctx.dialect.enable_highlight = true;
        ctx.dialect.enable_alert = false;
        assert!(evaluate_command(CommandId::FormatHighlight, &ctx).visible);
        assert!(!evaluate_command(CommandId::ParagraphAlert, &ctx).visible);
    }

    #[test]
    fn source_mode_and_ime_disable_paragraph_and_format_commands() {
        let mut ctx = CommandContext::default();
        assert!(evaluate_command(CommandId::FormatStrong, &ctx).enabled);
        assert!(evaluate_command(CommandId::ParagraphH1, &ctx).enabled);

        ctx.source_mode = true;
        assert!(!evaluate_command(CommandId::FormatStrong, &ctx).enabled);
        assert!(!evaluate_command(CommandId::ParagraphH1, &ctx).enabled);

        ctx.source_mode = false;
        ctx.ime_composing = true;
        assert!(!evaluate_command(CommandId::FormatStrong, &ctx).enabled);
        assert!(!evaluate_command(CommandId::ParagraphH1, &ctx).enabled);
    }
}
