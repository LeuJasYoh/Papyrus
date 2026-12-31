use papyrus_config::UiLanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedLang {
    ZhHans,
    En,
}

impl ResolvedLang {
    pub fn from_setting(setting: UiLanguage, system_locale_tag: &str) -> Self {
        match setting {
            UiLanguage::ZhHans => Self::ZhHans,
            UiLanguage::En => Self::En,
            UiLanguage::System => {
                let lower = system_locale_tag.to_ascii_lowercase();
                if lower.starts_with("zh") {
                    Self::ZhHans
                } else {
                    Self::En
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MsgKey {
    // Top-level menus
    MenuFile,
    MenuEdit,
    MenuParagraph,
    MenuFormat,
    MenuView,
    MenuThemes,
    ThemeMode,
    UserThemes,
    PaperDefault,
    ThemePaper,
    ThemeRescan,
    ThemeOpen,
    ThemeReset,
    ThemeFollow,
    ThemeLight,
    ThemeDark,
    PaperPlain,
    PaperDots,
    PaperRuled,
    MenuHelp,

    // Common dialogs & buttons
    BtnSave,
    BtnDiscard,
    BtnCancel,
    BtnOk,
    BtnClose,
    PromptUnsavedTitle,
    PromptUnsavedDetail,
    StatusReady,
    StatusSaved,
    StatusSourceModeExit,
    StatusWordCount,
    StatusReadingTimeLessThanOne,
    StatusReadingTimeMinutes,
    ZoomHint,

    // Core commands
    CmdFileNew,
    CmdFileNewWindow,
    CmdFileOpen,
    CmdFileOpenFolder,
    CmdFileOpenQuickly,
    CmdFileSave,
    CmdFileSaveAs,
    CmdFileSaveAsUtf8,
    CmdFileSaveAll,
    CmdFileClose,
    CmdFilePreferences,
    CmdEditUndo,
    CmdEditRedo,
    CmdEditCut,
    CmdEditCopy,
    CmdEditPaste,
    CmdEditFind,
    CmdEditReplace,
    CmdFormatClear,
    CmdViewToggleSidebar,
    CmdViewSourceMode,
    CmdViewZoomIn,
    CmdViewZoomOut,
    CmdViewActualSize,
    CmdHelpShortcuts,
    CmdHelpAbout,
}

impl MsgKey {
    pub const ALL: &'static [MsgKey] = &[
        MsgKey::MenuFile,
        MsgKey::MenuEdit,
        MsgKey::MenuParagraph,
        MsgKey::MenuFormat,
        MsgKey::MenuView,
        MsgKey::MenuThemes,
        MsgKey::PaperRuled,
        MsgKey::PaperDots,
        MsgKey::PaperPlain,
        MsgKey::ThemeDark,
        MsgKey::ThemeLight,
        MsgKey::ThemeFollow,
        MsgKey::ThemeReset,
        MsgKey::ThemeOpen,
        MsgKey::ThemeRescan,
        MsgKey::UserThemes,
        MsgKey::PaperDefault,
        MsgKey::ThemePaper,
        MsgKey::ThemeMode,
        MsgKey::MenuHelp,
        MsgKey::BtnSave,
        MsgKey::BtnDiscard,
        MsgKey::BtnCancel,
        MsgKey::BtnOk,
        MsgKey::BtnClose,
        MsgKey::PromptUnsavedTitle,
        MsgKey::PromptUnsavedDetail,
        MsgKey::StatusReady,
        MsgKey::StatusSaved,
        MsgKey::StatusSourceModeExit,
        MsgKey::StatusWordCount,
        MsgKey::StatusReadingTimeLessThanOne,
        MsgKey::StatusReadingTimeMinutes,
        MsgKey::ZoomHint,
        MsgKey::CmdFileNew,
        MsgKey::CmdFileNewWindow,
        MsgKey::CmdFileOpen,
        MsgKey::CmdFileOpenFolder,
        MsgKey::CmdFileOpenQuickly,
        MsgKey::CmdFileSave,
        MsgKey::CmdFileSaveAs,
        MsgKey::CmdFileSaveAsUtf8,
        MsgKey::CmdFileSaveAll,
        MsgKey::CmdFileClose,
        MsgKey::CmdFilePreferences,
        MsgKey::CmdEditUndo,
        MsgKey::CmdEditRedo,
        MsgKey::CmdEditCut,
        MsgKey::CmdEditCopy,
        MsgKey::CmdEditPaste,
        MsgKey::CmdEditFind,
        MsgKey::CmdEditReplace,
        MsgKey::CmdFormatClear,
        MsgKey::CmdViewToggleSidebar,
        MsgKey::CmdViewSourceMode,
        MsgKey::CmdViewZoomIn,
        MsgKey::CmdViewZoomOut,
        MsgKey::CmdViewActualSize,
        MsgKey::CmdHelpShortcuts,
        MsgKey::CmdHelpAbout,
    ];
}

pub struct Catalog;

impl Catalog {
    pub fn raw(lang: ResolvedLang, key: MsgKey) -> &'static str {
        match lang {
            ResolvedLang::ZhHans => Self::zh_hans(key).unwrap_or_else(|| Self::en(key)),
            ResolvedLang::En => Self::en(key),
        }
    }

    pub fn format(lang: ResolvedLang, key: MsgKey, args: &[(&str, &str)]) -> String {
        let mut out = Self::raw(lang, key).to_string();
        for (name, value) in args {
            let token = format!("{{{name}}}");
            out = out.replace(&token, value);
        }
        out
    }

    fn zh_hans(key: MsgKey) -> Option<&'static str> {
        Some(match key {
            MsgKey::MenuFile => "文件",
            MsgKey::MenuEdit => "编辑",
            MsgKey::MenuParagraph => "段落",
            MsgKey::MenuFormat => "格式",
            MsgKey::MenuView => "视图",
            MsgKey::MenuThemes => "主题",
            MsgKey::PaperRuled => "横线",
            MsgKey::PaperDots => "点阵",
            MsgKey::PaperPlain => "纯色",
            MsgKey::ThemeDark => "深色",
            MsgKey::ThemeLight => "浅色",
            MsgKey::ThemeFollow => "跟随界面",
            MsgKey::ThemeReset => "恢复主题默认",
            MsgKey::ThemeOpen => "打开主题目录",
            MsgKey::ThemeRescan => "重新扫描",
            MsgKey::UserThemes => "用户主题",
            MsgKey::PaperDefault => "主题默认",
            MsgKey::ThemePaper => "纸张",
            MsgKey::ThemeMode => "文档模式",
            MsgKey::MenuHelp => "帮助",
            MsgKey::BtnSave => "保存",
            MsgKey::BtnDiscard => "丢弃",
            MsgKey::BtnCancel => "取消",
            MsgKey::BtnOk => "确定",
            MsgKey::BtnClose => "关闭",
            MsgKey::PromptUnsavedTitle => "是否保存对“{name}”的更改？",
            MsgKey::PromptUnsavedDetail => "如果不保存，您的更改将会丢失。",
            MsgKey::StatusReady => "就绪",
            MsgKey::StatusSaved => "已保存：{name}",
            MsgKey::StatusSourceModeExit => "退出源代码模式",
            MsgKey::StatusWordCount => "{count} 词",
            MsgKey::StatusReadingTimeLessThanOne => "阅读约 ≤ 1 分钟",
            MsgKey::StatusReadingTimeMinutes => "阅读约 {minutes} 分钟",
            MsgKey::ZoomHint => "{percent}%",
            MsgKey::CmdFileNew => "新建",
            MsgKey::CmdFileNewWindow => "新建窗口",
            MsgKey::CmdFileOpen => "打开…",
            MsgKey::CmdFileOpenFolder => "打开文件夹…",
            MsgKey::CmdFileOpenQuickly => "快速打开…",
            MsgKey::CmdFileSave => "保存",
            MsgKey::CmdFileSaveAs => "另存为…",
            MsgKey::CmdFileSaveAsUtf8 => "另存为 UTF-8…",
            MsgKey::CmdFileSaveAll => "保存全部打开的文件…",
            MsgKey::CmdFileClose => "关闭",
            MsgKey::CmdFilePreferences => "偏好设置…",
            MsgKey::CmdEditUndo => "撤销",
            MsgKey::CmdEditRedo => "重做",
            MsgKey::CmdEditCut => "剪切",
            MsgKey::CmdEditCopy => "复制",
            MsgKey::CmdEditPaste => "粘贴",
            MsgKey::CmdEditFind => "查找…",
            MsgKey::CmdEditReplace => "替换",
            MsgKey::CmdFormatClear => "清除样式",
            MsgKey::CmdViewToggleSidebar => "显示／隐藏侧边栏",
            MsgKey::CmdViewSourceMode => "源代码模式",
            MsgKey::CmdViewZoomIn => "放大",
            MsgKey::CmdViewZoomOut => "缩小",
            MsgKey::CmdViewActualSize => "实际大小",
            MsgKey::CmdHelpShortcuts => "快捷键一览",
            MsgKey::CmdHelpAbout => "关于",
        })
    }

    fn en(key: MsgKey) -> &'static str {
        match key {
            MsgKey::MenuFile => "File",
            MsgKey::MenuEdit => "Edit",
            MsgKey::MenuParagraph => "Paragraph",
            MsgKey::MenuFormat => "Format",
            MsgKey::MenuView => "View",
            MsgKey::MenuThemes => "Themes",
            MsgKey::PaperRuled => "Ruled",
            MsgKey::PaperDots => "Dots",
            MsgKey::PaperPlain => "Plain",
            MsgKey::ThemeDark => "Dark",
            MsgKey::ThemeLight => "Light",
            MsgKey::ThemeFollow => "Follow shell",
            MsgKey::ThemeReset => "Restore theme default",
            MsgKey::ThemeOpen => "Open themes folder",
            MsgKey::ThemeRescan => "Rescan themes",
            MsgKey::UserThemes => "User themes",
            MsgKey::PaperDefault => "Theme default",
            MsgKey::ThemePaper => "Paper",
            MsgKey::ThemeMode => "Document mode",
            MsgKey::MenuHelp => "Help",
            MsgKey::BtnSave => "Save",
            MsgKey::BtnDiscard => "Don't Save",
            MsgKey::BtnCancel => "Cancel",
            MsgKey::BtnOk => "OK",
            MsgKey::BtnClose => "Close",
            MsgKey::PromptUnsavedTitle => "Do you want to save changes to \"{name}\"?",
            MsgKey::PromptUnsavedDetail => "Your changes will be lost if you don't save them.",
            MsgKey::StatusReady => "Ready",
            MsgKey::StatusSaved => "Saved: {name}",
            MsgKey::StatusSourceModeExit => "Exit Source Code Mode",
            MsgKey::StatusWordCount => "{count} words",
            MsgKey::StatusReadingTimeLessThanOne => "≤ 1 min read",
            MsgKey::StatusReadingTimeMinutes => "{minutes} min read",
            MsgKey::ZoomHint => "{percent}%",
            MsgKey::CmdFileNew => "New",
            MsgKey::CmdFileNewWindow => "New Window",
            MsgKey::CmdFileOpen => "Open…",
            MsgKey::CmdFileOpenFolder => "Open Folder…",
            MsgKey::CmdFileOpenQuickly => "Open Quickly…",
            MsgKey::CmdFileSave => "Save",
            MsgKey::CmdFileSaveAs => "Save As…",
            MsgKey::CmdFileSaveAsUtf8 => "Save As UTF-8…",
            MsgKey::CmdFileSaveAll => "Save All…",
            MsgKey::CmdFileClose => "Close",
            MsgKey::CmdFilePreferences => "Preferences…",
            MsgKey::CmdEditUndo => "Undo",
            MsgKey::CmdEditRedo => "Redo",
            MsgKey::CmdEditCut => "Cut",
            MsgKey::CmdEditCopy => "Copy",
            MsgKey::CmdEditPaste => "Paste",
            MsgKey::CmdEditFind => "Find…",
            MsgKey::CmdEditReplace => "Replace",
            MsgKey::CmdFormatClear => "Clear Format",
            MsgKey::CmdViewToggleSidebar => "Toggle Sidebar",
            MsgKey::CmdViewSourceMode => "Source Code Mode",
            MsgKey::CmdViewZoomIn => "Zoom In",
            MsgKey::CmdViewZoomOut => "Zoom Out",
            MsgKey::CmdViewActualSize => "Actual Size",
            MsgKey::CmdHelpShortcuts => "Keyboard Shortcuts",
            MsgKey::CmdHelpAbout => "About",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_placeholders(s: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{'
                && let Some(rel_end) = s[i + 1..].find('}')
            {
                out.insert(s[i + 1..i + 1 + rel_end].to_string());
                i += rel_end + 2;
                continue;
            }
            i += 1;
        }
        out
    }

    #[test]
    fn placeholders_match_across_languages() {
        for &key in MsgKey::ALL {
            let zh = Catalog::raw(ResolvedLang::ZhHans, key);
            let en = Catalog::raw(ResolvedLang::En, key);
            assert!(!zh.is_empty(), "empty zh string for {key:?}");
            assert!(!en.is_empty(), "empty en string for {key:?}");
            assert_eq!(
                extract_placeholders(zh),
                extract_placeholders(en),
                "placeholder mismatch for {key:?}"
            );
        }
    }

    #[test]
    fn format_replaces_named_placeholders() {
        let s = Catalog::format(
            ResolvedLang::ZhHans,
            MsgKey::PromptUnsavedTitle,
            &[("name", "notes.md")],
        );
        assert!(s.contains("notes.md"));
        assert!(!s.contains("{name}"));
    }
}
