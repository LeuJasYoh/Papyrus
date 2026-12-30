//! Reusable black-box Unicode QA helpers:
//! - Exact Unicode scalar comparison (NEVER normalizes NFC/NFD).
//! - Minimal HTML inner-text extraction.
//! - Independent ISO 32000-1 pure-Rust PDF content-stream + `/ToUnicode` CMap +
//!   `/ActualText` extractor (never imports internal `papyrus-media` PDF writer types).

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::ZlibDecoder;
use unicode_bidi::BidiClass;

// ============================================================================
// Exact Unicode scalar comparison helpers (NEVER normalize NFC/NFD)
// ============================================================================

pub fn format_scalars(s: &str) -> String {
    s.chars()
        .map(|c| format!("U+{:04X}", c as u32))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn first_scalar_diff(
    expected: &str,
    actual: &str,
) -> Option<(usize, Option<char>, Option<char>)> {
    let mut e = expected.chars();
    let mut a = actual.chars();
    let mut idx = 0usize;
    loop {
        match (e.next(), a.next()) {
            (Some(ec), Some(ac)) if ec == ac => idx += 1,
            (None, None) => return None,
            (ec, ac) => return Some((idx, ec, ac)),
        }
    }
}

pub fn assert_exact_scalars(label: &str, expected: &str, actual: &str) {
    if let Some((idx, ec, ac)) = first_scalar_diff(expected, actual) {
        let fmt_opt = |c: Option<char>| {
            c.map(|ch| format!("U+{:04X} ({:?})", ch as u32, ch))
                .unwrap_or_else(|| "<EOF>".to_string())
        };
        panic!(
            "[{label}] Unicode scalar mismatch at scalar index {idx}:\n  expected char: {}\n  actual char:   {}\n  expected text: {:?}\n  actual text:   {:?}\n  expected U+:   {}\n  actual U+:     {}",
            fmt_opt(ec),
            fmt_opt(ac),
            expected,
            actual,
            format_scalars(expected),
            format_scalars(actual),
        );
    }
}

// ============================================================================
// Minimal HTML entity & inner-text extractor
// ============================================================================

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

pub fn extract_body_inner_text_without_tags(html: &str) -> String {
    let start = html.find("<body>").map(|i| i + 6).unwrap_or(0);
    let end = html.rfind("</body>").unwrap_or(html.len());
    let slice = &html[start..end];
    let mut out = String::with_capacity(slice.len());
    let mut in_tag = false;
    for ch in slice.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&out)
}

// ============================================================================
// Independent ISO 32000-1 black-box PDF text & stream extractor (pure Rust)
// ============================================================================

#[derive(Debug, Default)]
pub struct CMap {
    bf_char: BTreeMap<(usize, u32), String>,
    bf_ranges: Vec<(usize, u32, u32, BfRangeTarget)>,
}

#[derive(Debug)]
enum BfRangeTarget {
    BaseUtf16Be(Vec<u8>),
    Array(Vec<String>),
}

impl CMap {
    pub fn parse(bytes: &[u8]) -> Self {
        let s = String::from_utf8_lossy(bytes);
        let mut cmap = CMap::default();
        let lines: Vec<&str> = s.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].trim();
            if line.ends_with("beginbfchar") {
                i += 1;
                while i < lines.len() && !lines[i].trim().starts_with("endbfchar") {
                    let tokens = extract_angle_hex_tokens(lines[i]);
                    if tokens.len() >= 2 {
                        let (src_len, src_code) = hex_to_code(&tokens[0]);
                        // ISO 32000-1 §9.10.3: CMap bfchar targets are raw UTF-16BE
                        // with NO leading BOM, so `<FEFF>` decodes to literal U+FEFF.
                        let dst = decode_raw_utf16be_hex(&tokens[1]);
                        cmap.bf_char.insert((src_len, src_code), dst);
                    }
                    i += 1;
                }
            } else if line.ends_with("beginbfrange") {
                i += 1;
                while i < lines.len() && !lines[i].trim().starts_with("endbfrange") {
                    let l = lines[i];
                    if let Some(bracket_start) = l.find('[') {
                        let head = extract_angle_hex_tokens(&l[..bracket_start]);
                        let tail = extract_angle_hex_tokens(&l[bracket_start..]);
                        if head.len() >= 2 {
                            let (src_len, start) = hex_to_code(&head[0]);
                            let (_, end) = hex_to_code(&head[1]);
                            let arr = tail.iter().map(|h| decode_raw_utf16be_hex(h)).collect();
                            cmap.bf_ranges
                                .push((src_len, start, end, BfRangeTarget::Array(arr)));
                        }
                    } else {
                        let tokens = extract_angle_hex_tokens(l);
                        if tokens.len() >= 3 {
                            let (src_len, start) = hex_to_code(&tokens[0]);
                            let (_, end) = hex_to_code(&tokens[1]);
                            let base = hex_to_bytes(&tokens[2]);
                            cmap.bf_ranges.push((
                                src_len,
                                start,
                                end,
                                BfRangeTarget::BaseUtf16Be(base),
                            ));
                        }
                    }
                    i += 1;
                }
            }
            i += 1;
        }
        cmap
    }

    pub fn decode_hex_string(&self, hex: &str) -> String {
        let bytes = hex_to_bytes(hex);
        let mut out = String::new();
        let is_two_byte = self.bf_char.keys().any(|(len, _)| *len == 2)
            || self.bf_ranges.iter().any(|(len, _, _, _)| *len == 2);
        let step = if is_two_byte && bytes.len() % 2 == 0 {
            2
        } else {
            1
        };
        let mut i = 0;
        while i + step <= bytes.len() {
            let code = if step == 2 {
                u32::from(bytes[i]) << 8 | u32::from(bytes[i + 1])
            } else {
                u32::from(bytes[i])
            };
            if let Some(mapped) = self.lookup(step, code) {
                out.push_str(&mapped);
            } else {
                out.push('\u{FFFD}');
            }
            i += step;
        }
        out
    }

    fn lookup(&self, byte_len: usize, code: u32) -> Option<String> {
        if let Some(s) = self.bf_char.get(&(byte_len, code)) {
            return Some(s.clone());
        }
        for (len, start, end, target) in &self.bf_ranges {
            if *len == byte_len && code >= *start && code <= *end {
                let delta = code - *start;
                match target {
                    BfRangeTarget::Array(arr) => {
                        return arr.get(delta as usize).cloned();
                    }
                    BfRangeTarget::BaseUtf16Be(base) => {
                        let mut b = base.clone();
                        if let Some(last) = b.last_mut() {
                            let sum = u32::from(*last) + delta;
                            *last = (sum & 0xFF) as u8;
                            if sum > 0xFF && b.len() >= 2 {
                                let prev_idx = b.len() - 2;
                                b[prev_idx] = b[prev_idx].wrapping_add((sum >> 8) as u8);
                            }
                        }
                        return Some(decode_raw_utf16be_bytes(&b));
                    }
                }
            }
        }
        None
    }
}

fn extract_angle_hex_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if let Some(close) = rest.find('>') {
            let inner = &rest[..close];
            if !inner.is_empty()
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b.is_ascii_whitespace())
            {
                out.push(
                    inner
                        .chars()
                        .filter(|c| c.is_ascii_hexdigit())
                        .collect::<String>(),
                );
            }
            rest = &rest[close + 1..];
        } else {
            break;
        }
    }
    out
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let clean: Vec<u8> = hex.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    let mut out = Vec::with_capacity(clean.len() / 2);
    let mut i = 0;
    while i + 1 < clean.len() {
        let hi = (clean[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (clean[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn hex_to_code(hex: &str) -> (usize, u32) {
    let bytes = hex_to_bytes(hex);
    let mut val = 0u32;
    for &b in &bytes {
        val = (val << 8) | u32::from(b);
    }
    (bytes.len(), val)
}

fn decode_raw_utf16be_bytes(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c))
        .collect();
    char::decode_utf16(units)
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect()
}

fn decode_raw_utf16be_hex(hex: &str) -> String {
    decode_raw_utf16be_bytes(&hex_to_bytes(hex))
}

fn decode_pdf_text_string_bytes(bytes: &[u8]) -> String {
    let slice = if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        &bytes[2..]
    } else {
        bytes
    };
    decode_raw_utf16be_bytes(slice)
}

fn decode_pdf_text_string_hex(hex: &str) -> String {
    decode_pdf_text_string_bytes(&hex_to_bytes(hex))
}

pub struct PdfObject {
    pub dict: String,
    pub stream: Option<Vec<u8>>,
}

pub fn parse_pdf_objects(pdf: &[u8]) -> BTreeMap<u32, PdfObject> {
    let mut objects = BTreeMap::new();
    let mut i = 0usize;
    while i < pdf.len() {
        if pdf[i].is_ascii_digit() && (i == 0 || pdf[i - 1] == b'\n' || pdf[i - 1] == b'\r') {
            let start = i;
            while i < pdf.len() && pdf[i].is_ascii_digit() {
                i += 1;
            }
            let obj_num = std::str::from_utf8(&pdf[start..i])
                .ok()
                .and_then(|s| s.parse::<u32>().ok());
            if let Some(num) = obj_num
                && i < pdf.len()
                && pdf[i] == b' '
            {
                let mut j = i + 1;
                while j < pdf.len() && pdf[j].is_ascii_digit() {
                    j += 1;
                }
                if pdf.get(j..j + 4) == Some(b" obj") {
                    let body_start = j + 4;
                    if let Some(end_rel) = find_subslice(&pdf[body_start..], b"endobj") {
                        let body = &pdf[body_start..body_start + end_rel];
                        objects.insert(num, parse_single_object(body));
                        i = body_start + end_rel + 6;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    objects
}

fn parse_single_object(body: &[u8]) -> PdfObject {
    if let Some(stream_pos) = find_subslice(body, b"stream") {
        let dict = String::from_utf8_lossy(&body[..stream_pos]).into_owned();
        let mut data_start = stream_pos + 6;
        if body.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if body.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let data_end = find_subslice(&body[data_start..], b"endstream")
            .map(|p| data_start + p)
            .unwrap_or(body.len());
        let mut raw = &body[data_start..data_end];
        while raw.ends_with(b"\n") || raw.ends_with(b"\r") {
            raw = &raw[..raw.len() - 1];
        }
        let stream = if dict.contains("/FlateDecode") {
            let mut dec = ZlibDecoder::new(raw);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                Some(out)
            } else {
                Some(raw.to_vec())
            }
        } else {
            Some(raw.to_vec())
        };
        PdfObject { dict, stream }
    } else {
        PdfObject {
            dict: String::from_utf8_lossy(body).into_owned(),
            stream: None,
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_indirect_ref(dict: &str, key: &str) -> Option<u32> {
    let idx = dict.find(key)?;
    let rest = dict[idx + key.len()..].trim_start();
    let mut parts = rest.split_whitespace();
    let num = parts.next()?.parse::<u32>().ok()?;
    let _gen = parts.next()?.parse::<u32>().ok()?;
    if parts.next()? == "R" {
        Some(num)
    } else {
        None
    }
}

fn extract_font_cmaps(
    objects: &BTreeMap<u32, PdfObject>,
    page_dict: &str,
) -> BTreeMap<String, CMap> {
    let mut font_section = page_dict.to_string();
    if let Some(res_ref) = parse_indirect_ref(page_dict, "/Resources")
        && let Some(res_obj) = objects.get(&res_ref)
    {
        font_section = res_obj.dict.clone();
    }
    if let Some(font_ref) = parse_indirect_ref(&font_section, "/Font")
        && let Some(font_obj) = objects.get(&font_ref)
    {
        font_section = font_obj.dict.clone();
    } else if let Some(idx) = font_section.find("/Font") {
        font_section = font_section[idx..].to_string();
    }

    let mut cmaps = BTreeMap::new();
    let tokens: Vec<&str> = font_section
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, '<' | '>' | '[' | ']'))
        .filter(|s| !s.is_empty())
        .collect();
    for w in tokens.windows(4) {
        if w[0].starts_with('/')
            && w[3] == "R"
            && let Ok(font_obj_id) = w[1].parse::<u32>()
            && let Some(font_obj) = objects.get(&font_obj_id)
            && let Some(cmap_id) = parse_indirect_ref(&font_obj.dict, "/ToUnicode")
            && let Some(cmap_obj) = objects.get(&cmap_id)
            && let Some(stream) = &cmap_obj.stream
        {
            cmaps.insert(w[0][1..].to_string(), CMap::parse(stream));
        }
    }
    cmaps
}

fn decode_pdf_literal_string(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        return decode_pdf_text_string_bytes(bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn extract_page_lines(stream: &[u8], cmaps: &BTreeMap<String, CMap>) -> Vec<String> {
    let s = String::from_utf8_lossy(stream);
    let mut lines: Vec<String> = Vec::new();
    let mut current_line = String::new();
    let mut current_font = String::new();
    let mut last_y: Option<f64> = None;
    let mut mc_stack: Vec<bool> = Vec::new();

    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut operands: Vec<String> = Vec::new();

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"<<") {
            let start = i;
            let mut depth = 0usize;
            while i + 1 < bytes.len() {
                if &bytes[i..i + 2] == b"<<" {
                    depth += 1;
                    i += 2;
                } else if &bytes[i..i + 2] == b">>" {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        if bytes[i] == b'<' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'>' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        if bytes[i] == b'(' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth -= 1;
                }
                i += 1;
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        if bytes[i] == b'[' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'(' {
                    i += 1;
                    let mut pdepth = 1usize;
                    while i < bytes.len() && pdepth > 0 {
                        if bytes[i] == b'\\' {
                            i += 2;
                            continue;
                        }
                        if bytes[i] == b'(' {
                            pdepth += 1;
                        } else if bytes[i] == b')' {
                            pdepth -= 1;
                        }
                        i += 1;
                    }
                    continue;
                }
                if bytes[i] == b'[' {
                    depth += 1;
                } else if bytes[i] == b']' {
                    depth -= 1;
                }
                i += 1;
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'<' | b'>' | b'(' | b')' | b'[' | b']' | b'%')
        {
            if i > start && bytes[i] == b'/' {
                break;
            }
            i += 1;
        }
        let tok = &s[start..i];
        match tok {
            "BT" | "ET" => operands.clear(),
            "Tf" => {
                if operands.len() >= 2
                    && let Some(stripped) = operands[operands.len() - 2].strip_prefix('/')
                {
                    current_font = stripped.to_string();
                }
                operands.clear();
            }
            "Tm" => {
                if operands.len() >= 6
                    && let Ok(y) = operands[operands.len() - 1].parse::<f64>()
                {
                    if let Some(prev_y) = last_y
                        && (y - prev_y).abs() > 1.5
                        && !current_line.is_empty()
                    {
                        lines.push(std::mem::take(&mut current_line));
                    }
                    last_y = Some(y);
                }
                operands.clear();
            }
            "Td" | "TD" => {
                if operands.len() >= 2
                    && let Ok(dy) = operands[operands.len() - 1].parse::<f64>()
                {
                    let new_y = last_y.unwrap_or(0.0) + dy;
                    if dy.abs() > 1.5 && !current_line.is_empty() {
                        lines.push(std::mem::take(&mut current_line));
                    }
                    last_y = Some(new_y);
                }
                operands.clear();
            }
            "T*" => {
                if !current_line.is_empty() {
                    lines.push(std::mem::take(&mut current_line));
                }
                operands.clear();
            }
            "BMC" => {
                mc_stack.push(false);
                operands.clear();
            }
            "BDC" => {
                let is_actual = if let Some(props) = operands.last()
                    && let Some(actual) = extract_actual_text_from_props(props)
                {
                    if !mc_stack.contains(&true) {
                        current_line.push_str(&actual);
                    }
                    true
                } else {
                    false
                };
                mc_stack.push(is_actual);
                operands.clear();
            }
            "EMC" => {
                mc_stack.pop();
                operands.clear();
            }
            "Tj" => {
                if !mc_stack.contains(&true)
                    && let Some(arg) = operands.last()
                {
                    current_line.push_str(&decode_pdf_text_token(arg, &current_font, cmaps));
                }
                operands.clear();
            }
            "TJ" => {
                if !mc_stack.contains(&true)
                    && let Some(arg) = operands.last()
                    && arg.starts_with('[')
                    && arg.ends_with(']')
                {
                    let inner = &arg[1..arg.len() - 1];
                    for elem in tokenize_tj_array(inner) {
                        current_line.push_str(&decode_pdf_text_token(&elem, &current_font, cmaps));
                    }
                }
                operands.clear();
            }
            _ => {
                let is_operand = tok.starts_with('/')
                    || tok
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
                    || matches!(tok, "true" | "false" | "null");
                if is_operand {
                    operands.push(tok.to_string());
                } else {
                    operands.clear();
                }
            }
        }
    }
    if !current_line.is_empty() {
        lines.push(current_line);
    }
    lines
}

fn extract_actual_text_from_props(props: &str) -> Option<String> {
    let idx = props.find("/ActualText")?;
    let rest = props[idx + "/ActualText".len()..].trim_start();
    if let Some(after) = rest.strip_prefix('<') {
        let end = after.find('>')?;
        return Some(decode_pdf_text_string_hex(&after[..end]));
    }
    if let Some(after) = rest.strip_prefix('(') {
        let mut raw = Vec::new();
        let b = after.as_bytes();
        let mut i = 0;
        let mut depth = 1usize;
        while i < b.len() && depth > 0 {
            if b[i] == b'\\' && i + 1 < b.len() {
                i += 1;
                match b[i] {
                    b'n' => raw.push(b'\n'),
                    b'r' => raw.push(b'\r'),
                    b't' => raw.push(b'\t'),
                    b'(' | b')' | b'\\' => raw.push(b[i]),
                    b'0'..=b'7' => {
                        let mut oct = b[i] - b'0';
                        for _ in 0..2 {
                            if i + 1 < b.len() && (b'0'..=b'7').contains(&b[i + 1]) {
                                i += 1;
                                oct = oct.wrapping_mul(8).wrapping_add(b[i] - b'0');
                            } else {
                                break;
                            }
                        }
                        raw.push(oct);
                    }
                    other => raw.push(other),
                }
            } else if b[i] == b'(' {
                depth += 1;
                raw.push(b'(');
            } else if b[i] == b')' {
                depth -= 1;
                if depth > 0 {
                    raw.push(b')');
                }
            } else {
                raw.push(b[i]);
            }
            i += 1;
        }
        return Some(decode_pdf_literal_string(&raw));
    }
    None
}

fn tokenize_tj_array(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'>' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push(inner[start..i].to_string());
        } else if bytes[i] == b'(' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth -= 1;
                }
                i += 1;
            }
            out.push(inner[start..i].to_string());
        } else {
            i += 1;
        }
    }
    out
}

fn visual_rtl_tj_to_logical(decoded: String) -> String {
    if decoded.chars().count() > 1
        && decoded
            .chars()
            .all(|c| matches!(unicode_bidi::bidi_class(c), BidiClass::R | BidiClass::AL))
    {
        decoded.chars().rev().collect()
    } else {
        decoded
    }
}

fn decode_pdf_text_token(tok: &str, font: &str, cmaps: &BTreeMap<String, CMap>) -> String {
    if tok.starts_with('<') && tok.ends_with('>') {
        let hex = &tok[1..tok.len() - 1];
        if let Some(cmap) = cmaps.get(font) {
            return visual_rtl_tj_to_logical(cmap.decode_hex_string(hex));
        }
        return String::from_utf8_lossy(&hex_to_bytes(hex)).into_owned();
    }
    if tok.starts_with('(') && tok.ends_with(')') {
        return decode_pdf_literal_string(&tok.as_bytes()[1..tok.len() - 1]);
    }
    String::new()
}

pub fn extract_pdf_pages_text(pdf_bytes: &[u8]) -> Vec<Vec<String>> {
    let objects = parse_pdf_objects(pdf_bytes);
    let mut pages = Vec::new();
    for obj in objects.values() {
        if obj.dict.contains("/Type /Page") && !obj.dict.contains("/Type /Pages") {
            let cmaps = extract_font_cmaps(&objects, &obj.dict);
            if let Some(content_id) = parse_indirect_ref(&obj.dict, "/Contents")
                && let Some(content_obj) = objects.get(&content_id)
                && let Some(stream) = &content_obj.stream
            {
                pages.push(extract_page_lines(stream, &cmaps));
            }
        }
    }
    pages
}

/// Extract decompressed PDF page content streams in page order for structural assertions.
pub fn extract_pdf_page_streams(pdf_bytes: &[u8]) -> Vec<String> {
    let objects = parse_pdf_objects(pdf_bytes);
    let mut streams = Vec::new();
    for obj in objects.values() {
        if obj.dict.contains("/Type /Page")
            && !obj.dict.contains("/Type /Pages")
            && let Some(content_id) = parse_indirect_ref(&obj.dict, "/Contents")
            && let Some(content_obj) = objects.get(&content_id)
            && let Some(stream) = &content_obj.stream
        {
            streams.push(String::from_utf8_lossy(stream).into_owned());
        }
    }
    streams
}
