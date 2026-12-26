use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellingIssue {
    /// UTF-16 code unit start index in the checked text.
    pub start_utf16: u32,
    /// UTF-16 code unit length in the checked text.
    pub len_utf16: u32,
    pub suggestions: Vec<String>,
}

/// Probe and run Windows native `ISpellCheckerFactory` / `ISpellChecker` COM API.
#[cfg(windows)]
pub fn check_spelling_native(language_tag: &str, text: &str) -> io::Result<Vec<SpellingIssue>> {
    use windows::Win32::Globalization::{ISpellCheckerFactory, SpellCheckerFactory};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::core::{HSTRING, PCWSTR};

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Paired with successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    // SAFETY: Standard Windows COM initialization and ISpellCheckerFactory calls.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _guard = ComGuard(hr.is_ok());

        let factory: ISpellCheckerFactory =
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| io::Error::other(format!("SpellCheckerFactory unavailable: {e}")))?;

        let lang = HSTRING::from(language_tag);
        let supported = factory
            .IsSupported(PCWSTR(lang.as_ptr()))
            .map_err(|e| io::Error::other(format!("IsSupported failed: {e}")))?;
        if !supported.as_bool() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("language pack not installed for {language_tag}"),
            ));
        }

        let checker = factory
            .CreateSpellChecker(PCWSTR(lang.as_ptr()))
            .map_err(|e| io::Error::other(format!("CreateSpellChecker failed: {e}")))?;

        let input = HSTRING::from(text);
        let errors = checker
            .Check(PCWSTR(input.as_ptr()))
            .map_err(|e| io::Error::other(format!("Check failed: {e}")))?;

        let mut issues = Vec::new();
        loop {
            let mut err_opt = None;
            let hr = errors.Next(&mut err_opt);
            if hr != windows::Win32::Foundation::S_OK {
                break;
            }
            let Some(err) = err_opt else {
                break;
            };
            let start = err.StartIndex().unwrap_or(0);
            let len = err.Length().unwrap_or(0);
            let word_utf16: Vec<u16> = text
                .encode_utf16()
                .skip(start as usize)
                .take(len as usize)
                .collect();
            let word = String::from_utf16_lossy(&word_utf16);
            let mut suggestions = Vec::new();
            if let Ok(enum_sugg) = checker.Suggest(PCWSTR(HSTRING::from(word.as_str()).as_ptr())) {
                let mut buf = [windows::core::PWSTR::null(); 8];
                let mut fetched = 0u32;
                if enum_sugg.Next(&mut buf, Some(&mut fetched)).is_ok() {
                    for pw in buf.iter().take(fetched as usize) {
                        if let Ok(s) = pw.to_string() {
                            suggestions.push(s);
                        }
                        windows::Win32::System::Com::CoTaskMemFree(Some(pw.0.cast()));
                    }
                }
            }
            issues.push(SpellingIssue {
                start_utf16: start,
                len_utf16: len,
                suggestions,
            });
        }
        Ok(issues)
    }
}

#[cfg(not(windows))]
pub fn check_spelling_native(_language_tag: &str, _text: &str) -> io::Result<Vec<SpellingIssue>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "ISpellChecker is only available on Windows",
    ))
}

/// Enumerate installed Windows native spell-checking language tags.
#[cfg(windows)]
pub fn supported_spellcheck_languages() -> io::Result<Vec<String>> {
    use windows::Win32::Globalization::{ISpellCheckerFactory, SpellCheckerFactory};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Paired with successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    // SAFETY: Standard COM calls to enumerate SupportedLanguages.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _guard = ComGuard(hr.is_ok());

        let factory: ISpellCheckerFactory =
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| io::Error::other(format!("SpellCheckerFactory unavailable: {e}")))?;

        let enum_langs = factory
            .SupportedLanguages()
            .map_err(|e| io::Error::other(format!("SupportedLanguages failed: {e}")))?;

        let mut langs = Vec::new();
        let mut buf = [windows::core::PWSTR::null(); 16];
        loop {
            let mut fetched = 0u32;
            let _ = enum_langs.Next(&mut buf, Some(&mut fetched));
            if fetched == 0 {
                break;
            }
            for pw in buf.iter().take(fetched as usize) {
                if let Ok(s) = pw.to_string() {
                    langs.push(s);
                }
                CoTaskMemFree(Some(pw.0.cast()));
            }
        }
        Ok(langs)
    }
}

#[cfg(not(windows))]
pub fn supported_spellcheck_languages() -> io::Result<Vec<String>> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_ispellchecker_poc_probes_supported_languages_and_checks_if_available() {
        let langs = supported_spellcheck_languages()
            .expect("SpellCheckerFactory COM object should instantiate on Windows");
        eprintln!("ISpellChecker supported languages on this host: {langs:?}");
        if let Some(en_tag) = langs
            .iter()
            .find(|l| l.to_ascii_lowercase().starts_with("en"))
        {
            let issues = check_spelling_native(en_tag, "中文测试 hello wrld papyrus")
                .expect("check_spelling_native should succeed for installed English tag");
            assert!(
                issues
                    .iter()
                    .any(|i| i.start_utf16 == 11 && i.len_utf16 == 4),
                "expected typo 'wrld' at utf16 offset 11..15, got: {issues:?}"
            );
            assert!(
                issues.iter().all(|i| i.start_utf16 >= 5),
                "unexpected issue on Chinese prefix: {issues:?}"
            );
        }
    }
}
