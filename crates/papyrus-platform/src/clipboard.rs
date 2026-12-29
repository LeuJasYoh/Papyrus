use std::io;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClipboardSnapshot {
    pub plain_text: Option<String>,
    pub html_fragment: Option<String>,
}

const HEADER_TEMPLATE: &str = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
const HTML_PREFIX: &str = "<html>\r\n<body>\r\n<!--StartFragment-->";
const HTML_SUFFIX: &str = "<!--EndFragment-->\r\n</body>\r\n</html>";

/// Encodes an HTML fragment into the Windows `CF_HTML` UTF-8 byte format with
/// exact 10-digit zero-padded byte offsets.
pub fn format_cf_html(html_fragment: &str) -> Vec<u8> {
    let start_html = HEADER_TEMPLATE.len();
    let start_fragment = start_html + HTML_PREFIX.len();
    let end_fragment = start_fragment + html_fragment.len();
    let end_html = end_fragment + HTML_SUFFIX.len();

    let header = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n"
    );
    debug_assert_eq!(header.len(), HEADER_TEMPLATE.len());

    let mut out = Vec::with_capacity(end_html + 1);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(HTML_PREFIX.as_bytes());
    out.extend_from_slice(html_fragment.as_bytes());
    out.extend_from_slice(HTML_SUFFIX.as_bytes());
    out
}

/// Extracts the HTML fragment from a Windows `CF_HTML` UTF-8 payload.
pub fn parse_cf_html(bytes: &[u8]) -> Option<String> {
    let trimmed = match bytes.iter().position(|&b| b == 0) {
        Some(pos) => &bytes[..pos],
        None => bytes,
    };
    let text = std::str::from_utf8(trimmed).ok()?;

    let mut start_fragment: Option<usize> = None;
    let mut end_fragment: Option<usize> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("StartFragment:") {
            start_fragment = rest.trim().parse::<usize>().ok();
        } else if let Some(rest) = line.strip_prefix("EndFragment:") {
            end_fragment = rest.trim().parse::<usize>().ok();
        }
        if start_fragment.is_some() && end_fragment.is_some() {
            break;
        }
    }

    if let (Some(start), Some(end)) = (start_fragment, end_fragment)
        && start <= end
        && end <= trimmed.len()
        && let Ok(fragment) = std::str::from_utf8(&trimmed[start..end])
    {
        return Some(fragment.to_string());
    }

    // Fallback: look for <!--StartFragment--> ... <!--EndFragment--> markers.
    let start_marker = "<!--StartFragment-->";
    let end_marker = "<!--EndFragment-->";
    let s = text.find(start_marker)? + start_marker.len();
    let e = text[s..].find(end_marker)? + s;
    Some(text[s..e].to_string())
}

#[cfg(windows)]
pub fn write_clipboard_text_and_html(
    plain_text: &str,
    html_fragment: Option<&str>,
) -> io::Result<()> {
    use std::ptr;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    unsafe fn set_global_bytes(format: u32, data: &[u8]) -> io::Result<()> {
        // SAFETY: Caller owns the open clipboard. The new movable block cannot overlap
        // data and is locked for the copy. Only successful SetClipboardData transfers
        // ownership to Windows. All earlier failures release our allocation.
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len());
            if hmem.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ptr_mem = GlobalLock(hmem);
            if ptr_mem.is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(hmem);
                return Err(error);
            }
            ptr::copy_nonoverlapping(data.as_ptr(), ptr_mem.cast::<u8>(), data.len());
            GlobalUnlock(hmem);
            if SetClipboardData(format, hmem).is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(hmem);
                return Err(error);
            }
            Ok(())
        }
    }

    // SAFETY: The clipboard stays open through both writes. The UTF-16 vector
    // contains initialized padding-free units and outlives its borrowed byte view.
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = (|| -> io::Result<()> {
            if EmptyClipboard() == 0 {
                return Err(io::Error::last_os_error());
            }

            let utf16: Vec<u16> = plain_text.encode_utf16().chain(Some(0)).collect();
            let utf16_bytes =
                std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), utf16.len() * 2);
            set_global_bytes(u32::from(CF_UNICODETEXT), utf16_bytes)?;

            if let Some(html) = html_fragment {
                let format_name: Vec<u16> = "HTML Format\0".encode_utf16().collect();
                let cf_html = RegisterClipboardFormatW(format_name.as_ptr());
                if cf_html == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut payload = format_cf_html(html);
                payload.push(0);
                set_global_bytes(cf_html, &payload)?;
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}

#[cfg(windows)]
pub fn read_clipboard_text_and_html() -> io::Result<ClipboardSnapshot> {
    use std::ptr;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    unsafe fn read_format_bytes(format: u32) -> Option<Vec<u8>> {
        // SAFETY: Caller keeps the clipboard open and requests only HGLOBAL formats.
        // Copy at most GlobalSize bytes while locked. The system owns the handle,
        // and only the owned copy survives GlobalUnlock.
        unsafe {
            if IsClipboardFormatAvailable(format) == 0 {
                return None;
            }
            let hmem = GetClipboardData(format);
            if hmem.is_null() {
                return None;
            }
            let size = GlobalSize(hmem);
            if size == 0 || size > isize::MAX as usize {
                return None;
            }
            let mut out = Vec::new();
            out.try_reserve_exact(size).ok()?;
            let ptr_mem = GlobalLock(hmem);
            if ptr_mem.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(ptr_mem.cast::<u8>(), size);
            out.extend_from_slice(slice);
            GlobalUnlock(hmem);
            Some(out)
        }
    }

    // SAFETY: Single OpenClipboard..CloseClipboard transaction.
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let plain_text = read_format_bytes(u32::from(CF_UNICODETEXT)).map(|bytes| {
            let u16s: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&v| v != 0)
                .collect();
            String::from_utf16_lossy(&u16s)
        });

        let format_name: Vec<u16> = "HTML Format\0".encode_utf16().collect();
        let cf_html = RegisterClipboardFormatW(format_name.as_ptr());
        let html_fragment = if cf_html != 0 {
            read_format_bytes(cf_html).and_then(|bytes| parse_cf_html(&bytes))
        } else {
            None
        };

        CloseClipboard();
        Ok(ClipboardSnapshot {
            plain_text,
            html_fragment,
        })
    }
}

#[cfg(not(windows))]
pub fn write_clipboard_text_and_html(
    _plain_text: &str,
    _html_fragment: Option<&str>,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "CF_HTML clipboard bridge is only implemented on Windows",
    ))
}

#[cfg(not(windows))]
pub fn read_clipboard_text_and_html() -> io::Result<ClipboardSnapshot> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "CF_HTML clipboard bridge is only implemented on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_roundtrip_handles_cjk_utf8_byte_offsets() {
        let fragment = "<p><strong>中文测试</strong> 与 <em>Papyrus</em></p>";
        let encoded = format_cf_html(fragment);
        let decoded = parse_cf_html(&encoded).expect("valid CF_HTML");
        assert_eq!(decoded, fragment);
    }

    #[cfg(windows)]
    #[test]
    fn win32_clipboard_roundtrips_plain_and_html_atomically() {
        let plain = "Papyrus 剪贴板 PoC";
        let html = "<p><strong>Papyrus</strong> 剪贴板 PoC</p>";
        write_clipboard_text_and_html(plain, Some(html)).expect("write clipboard");
        let snap = read_clipboard_text_and_html().expect("read clipboard");
        assert_eq!(snap.plain_text.as_deref(), Some(plain));
        assert_eq!(snap.html_fragment.as_deref(), Some(html));
    }
}
