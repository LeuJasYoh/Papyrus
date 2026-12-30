//! Principled file encoding detection, verification, and strict decoding.
//!
//! Detection follows a strict precedence hierarchy:
//! 1. **Definitive signals**: explicit BOM (UTF-8, UTF-16 LE/BE), BOM-less UTF-16
//!    endianness structure, and strict UTF-8 validation.
//! 2. **Multi-candidate legacy evaluation**: decode with each legacy candidate
//!    (`GBK`, `GB18030`, `Shift_JIS`, `Big5`, `EUC-JP`, `EUC-KR`, `Windows-1252`),
//!    require zero decoder errors and an exact byte-for-byte **lossless round-trip**,
//!    and score decoded text per non-ASCII byte using script/tier/context features.
//! 3. **Confidence & ambiguity policy**: only a high-scoring winner with a clear
//!    margin over the runner-up is accepted. Writable `Encoding::Gbk` additionally
//!    requires at least 4 non-ASCII bytes (2 multi-byte characters). Unsupported
//!    legacy encodings (e.g. Shift_JIS, Big5, GB18030 4-byte, Windows-1252) and
//!    ambiguous or corrupt inputs always open **read-only** to protect disk bytes.

use std::io;

use encoding_rs::{BIG5, EUC_JP, EUC_KR, GB18030, GBK, SHIFT_JIS, WINDOWS_1252};

use crate::Encoding;

/// Maximum byte prefix scored for statistical legacy encoding ranking.
/// Full-file lossless decode + round-trip verification still covers the entire slice.
const SCORE_SAMPLE_LIMIT: usize = 64 * 1024;

/// Supported legacy candidate encodings evaluated when a file is not valid UTF-8/UTF-16.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyCandidate {
    Gbk,
    Gb18030,
    ShiftJis,
    Big5,
    EucJp,
    EucKr,
    Windows1252,
}

impl LegacyCandidate {
    pub fn label(self) -> &'static str {
        match self {
            Self::Gbk => "GBK",
            Self::Gb18030 => "GB18030",
            Self::ShiftJis => "Shift_JIS",
            Self::Big5 => "Big5",
            Self::EucJp => "EUC-JP",
            Self::EucKr => "EUC-KR",
            Self::Windows1252 => "Windows-1252",
        }
    }

    pub(crate) fn encoding_rs(self) -> &'static encoding_rs::Encoding {
        match self {
            Self::Gbk => GBK,
            Self::Gb18030 => GB18030,
            Self::ShiftJis => SHIFT_JIS,
            Self::Big5 => BIG5,
            Self::EucJp => EUC_JP,
            Self::EucKr => EUC_KR,
            Self::Windows1252 => WINDOWS_1252,
        }
    }
}

/// Confidence level of automatic encoding detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionConfidence {
    /// Explicit BOM, unambiguous BOM-less UTF-16, or strict valid UTF-8.
    Definitive,
    /// Lossless legacy candidate with strong statistical score and clear margin.
    High,
    /// Multiple plausible candidates or insufficient evidence; opened read-only.
    Ambiguous,
    /// Binary, NUL-bearing, or unrecoverable byte stream; opened read-only.
    Corrupt,
}

/// Per-candidate evaluation details for diagnostics and testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateScore {
    pub candidate: LegacyCandidate,
    pub score: i64,
}

/// Complete result of automatic encoding detection and decoding.
#[derive(Debug, Clone)]
pub struct DetectionOutcome {
    pub text: String,
    /// Writable `Encoding` when supported and high-confidence; otherwise `Encoding::Utf8`
    /// (with `read_only = true`).
    pub encoding: Encoding,
    /// Detected legacy candidate when non-UTF-8/UTF-16 (including read-only previews).
    pub detected_legacy: Option<LegacyCandidate>,
    pub confidence: DetectionConfidence,
    /// `true` whenever saving back in place must be forbidden to protect original bytes.
    pub read_only: bool,
    pub warning: Option<String>,
    pub candidates: Vec<CandidateScore>,
}

pub fn encoding_label(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Utf8 => "UTF-8",
        Encoding::Utf8Bom => "UTF-8 BOM",
        Encoding::Utf16Le => "UTF-16 LE",
        Encoding::Utf16LeBom => "UTF-16 LE BOM",
        Encoding::Utf16Be => "UTF-16 BE",
        Encoding::Utf16BeBom => "UTF-16 BE BOM",
        Encoding::Gbk => "GBK",
    }
}

/// Strictly decode `bytes` using the caller-specified `encoding`.
/// Returns `InvalidData` if the bytes cannot losslessly decode and round-trip
/// under `encoding` (protecting against silent mojibake or lossy writes).
pub fn decode_strict(bytes: &[u8], encoding: Encoding) -> io::Result<String> {
    match encoding {
        Encoding::Utf8 => {
            let text = std::str::from_utf8(bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "文件不是有效的 UTF-8 编码")
            })?;
            if text.contains('\0') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "文件包含 NUL 字节，无法作为 UTF-8 文本打开",
                ));
            }
            Ok(text.to_owned())
        }
        Encoding::Utf8Bom => {
            let rest = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "文件缺少 UTF-8 BOM 头")
            })?;
            let text = std::str::from_utf8(rest).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "文件不是有效的 UTF-8 BOM 编码")
            })?;
            if text.contains('\0') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "文件包含 NUL 字节，无法作为 UTF-8 BOM 文本打开",
                ));
            }
            Ok(text.to_owned())
        }
        Encoding::Utf16Le => decode_utf16(bytes, true)
            .filter(|t| !t.contains('\0'))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "文件不是有效的 UTF-16 LE 编码")
            }),
        Encoding::Utf16LeBom => {
            let rest = bytes.strip_prefix(&[0xff, 0xfe]).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "文件缺少 UTF-16 LE BOM 头")
            })?;
            decode_utf16(rest, true)
                .filter(|t| !t.contains('\0'))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "文件不是有效的 UTF-16 LE BOM 编码",
                    )
                })
        }
        Encoding::Utf16Be => decode_utf16(bytes, false)
            .filter(|t| !t.contains('\0'))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "文件不是有效的 UTF-16 BE 编码")
            }),
        Encoding::Utf16BeBom => {
            let rest = bytes.strip_prefix(&[0xfe, 0xff]).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "文件缺少 UTF-16 BE BOM 头")
            })?;
            decode_utf16(rest, false)
                .filter(|t| !t.contains('\0'))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "文件不是有效的 UTF-16 BE BOM 编码",
                    )
                })
        }
        Encoding::Gbk => {
            if bytes.contains(&0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "文件包含 NUL 字节，无法作为 GBK 文本打开",
                ));
            }
            let (text, had_errors) = GBK.decode_without_bom_handling(bytes);
            if had_errors {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "文件不是有效的 GBK 编码",
                ));
            }
            let (reencoded, _, encode_errors) = GBK.encode(&text);
            if encode_errors || reencoded.as_ref() != bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "文件包含 GBK 无法无损往返的字节序列",
                ));
            }
            Ok(text.into_owned())
        }
    }
}

/// Detect encoding and decode `bytes` using definitive signals first, followed by
/// multi-candidate lossless round-trip verification and principled scoring.
pub fn detect_and_decode(bytes: &[u8]) -> DetectionOutcome {
    // 1. Explicit BOM (highest precedence, definitive).
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return match std::str::from_utf8(rest) {
            Ok(text) if !text.contains('\0') => DetectionOutcome {
                text: text.to_owned(),
                encoding: Encoding::Utf8Bom,
                detected_legacy: None,
                confidence: DetectionConfidence::Definitive,
                read_only: false,
                warning: None,
                candidates: Vec::new(),
            },
            Ok(text) => DetectionOutcome {
                text: text.to_owned(),
                encoding: Encoding::Utf8Bom,
                detected_legacy: None,
                confidence: DetectionConfidence::Corrupt,
                read_only: true,
                warning: Some("文件包含 NUL 字节，已进入只读预览".into()),
                candidates: Vec::new(),
            },
            Err(_) => DetectionOutcome {
                text: String::from_utf8_lossy(rest).into_owned(),
                encoding: Encoding::Utf8Bom,
                detected_legacy: None,
                confidence: DetectionConfidence::Corrupt,
                read_only: true,
                warning: Some("文件编码可疑，已进入只读预览".into()),
                candidates: Vec::new(),
            },
        };
    }

    for (bom, little, encoding) in [
        ([0xff, 0xfe], true, Encoding::Utf16LeBom),
        ([0xfe, 0xff], false, Encoding::Utf16BeBom),
    ] {
        if let Some(rest) = bytes.strip_prefix(&bom) {
            return match decode_utf16(rest, little) {
                Some(text) if !text.contains('\0') => DetectionOutcome {
                    text,
                    encoding,
                    detected_legacy: None,
                    confidence: DetectionConfidence::Definitive,
                    read_only: false,
                    warning: None,
                    candidates: Vec::new(),
                },
                _ => DetectionOutcome {
                    text: String::from_utf8_lossy(rest).into_owned(),
                    encoding,
                    detected_legacy: None,
                    confidence: DetectionConfidence::Corrupt,
                    read_only: true,
                    warning: Some("文件编码可疑，已进入只读预览".into()),
                    candidates: Vec::new(),
                },
            };
        }
    }

    // 2. BOM-less UTF-16 detection (must run before strict UTF-8 since ASCII in UTF-16
    //    contains 0x00 bytes which are syntactically valid UTF-8).
    let pairs = bytes.len() / 2;
    if pairs > 0 && bytes.len().is_multiple_of(2) {
        let odd_zero = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[1] == 0 && p[0] != 0)
            .count();
        let even_zero = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[0] == 0 && p[1] != 0)
            .count();
        for (count, other, little, encoding) in [
            (odd_zero, even_zero, true, Encoding::Utf16Le),
            (even_zero, odd_zero, false, Encoding::Utf16Be),
        ] {
            if count * 3 >= pairs
                && count > other
                && let Some(text) = decode_utf16(bytes, little)
                && !text.contains('\0')
                && !has_excessive_c0_controls(&text)
            {
                return DetectionOutcome {
                    text,
                    encoding,
                    detected_legacy: None,
                    confidence: DetectionConfidence::Definitive,
                    read_only: false,
                    warning: None,
                    candidates: Vec::new(),
                };
            }
        }
    }

    // 3. Strict UTF-8 validation (no BOM).
    if let Ok(text) = std::str::from_utf8(bytes) {
        let has_nul = text.contains('\0');
        return DetectionOutcome {
            text: text.to_owned(),
            encoding: Encoding::Utf8,
            detected_legacy: None,
            confidence: if has_nul {
                DetectionConfidence::Corrupt
            } else {
                DetectionConfidence::Definitive
            },
            read_only: has_nul,
            warning: has_nul.then(|| "文件包含 NUL 字节，已进入只读预览".into()),
            candidates: Vec::new(),
        };
    }

    // 4. Reject binary/NUL-bearing payloads immediately before legacy scoring.
    if bytes.contains(&0) {
        return DetectionOutcome {
            text: String::from_utf8_lossy(bytes).into_owned(),
            encoding: Encoding::Utf8,
            detected_legacy: None,
            confidence: DetectionConfidence::Corrupt,
            read_only: true,
            warning: Some("文件包含二进制或损坏字节，已进入只读预览".into()),
            candidates: Vec::new(),
        };
    }

    // 5. Multi-candidate lossless decode + statistical/script scoring.
    detect_legacy(bytes)
}

struct EvaluatedCandidate {
    candidate: LegacyCandidate,
    text: String,
    score: i64,
}

fn detect_legacy(bytes: &[u8]) -> DetectionOutcome {
    // The first high byte starts a character for every legacy candidate.
    // Decode and verify the entire file, then rank the informative suffix.
    let prefix = bytes
        .iter()
        .position(|b| !b.is_ascii())
        .unwrap_or(bytes.len());
    let evidence = &bytes[prefix..];
    let non_ascii_bytes = evidence.iter().filter(|&&b| b >= 0x80).count();
    let mut evaluated: Vec<EvaluatedCandidate> = Vec::with_capacity(6);

    // Evaluate GBK first; only evaluate GB18030 if GBK did not achieve a lossless
    // round-trip (since 2-byte GBK is an identical subset of GB18030).
    let gbk_eval = evaluate_candidate(bytes, LegacyCandidate::Gbk);
    let gbk_lossless = gbk_eval.is_some();
    if let Some(ev) = gbk_eval {
        evaluated.push(ev);
    } else if let Some(ev) = evaluate_candidate(bytes, LegacyCandidate::Gb18030) {
        evaluated.push(ev);
    }

    for candidate in [
        LegacyCandidate::ShiftJis,
        LegacyCandidate::Big5,
        LegacyCandidate::EucJp,
        LegacyCandidate::EucKr,
        LegacyCandidate::Windows1252,
    ] {
        if let Some(ev) = evaluate_candidate(bytes, candidate) {
            evaluated.push(ev);
        }
    }

    evaluated.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| candidate_priority(a.candidate).cmp(&candidate_priority(b.candidate)))
    });

    let scores: Vec<CandidateScore> = evaluated
        .iter()
        .map(|ev| CandidateScore {
            candidate: ev.candidate,
            score: ev.score,
        })
        .collect();

    let Some(best) = evaluated.first() else {
        return DetectionOutcome {
            text: String::from_utf8_lossy(bytes).into_owned(),
            encoding: Encoding::Utf8,
            detected_legacy: None,
            confidence: DetectionConfidence::Corrupt,
            read_only: true,
            warning: Some("文件编码无法识别，已进入只读预览".into()),
            candidates: scores,
        };
    };

    let runner_up_score = evaluated.get(1).map(|ev| ev.score);
    let margin = runner_up_score.map_or(i64::MAX, |s| best.score - s);

    // Short non-ASCII sequences carry higher ambiguity risk; require stronger margin
    // and disallow writable GBK for < 4 non-ASCII bytes (fewer than 2 CJK characters).
    let min_score = if non_ascii_bytes < 8 { 80 } else { 70 };
    let min_margin = if non_ascii_bytes < 8 { 20 } else { 15 };

    // Half-width kana can form ordinary GB2312 pairs even when both
    // detectors prefer Chinese. Keep this overlap read-only.
    let kana_run = evidence.split(|b| b.is_ascii()).next().unwrap_or_default();
    let kana_overlap = kana_run.len() == non_ascii_bytes
        && kana_run.iter().all(|b| (0xa1..=0xdf).contains(b))
        && evaluated
            .iter()
            .any(|ev| ev.candidate == LegacyCandidate::ShiftJis);
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(evidence, true);
    let guess = detector.guess(None, chardetng::Utf8Detection::Deny);
    let disputed = evaluated.iter().any(|ev| {
        ev.candidate.encoding_rs() == guess
            && ev.candidate != best.candidate
            && ev.score >= min_score
    });
    let agreed_gbk = guess == GBK && best.candidate == LegacyCandidate::Gbk && non_ascii_bytes >= 8;
    let high_confidence = best.score >= min_score
        && (margin >= min_margin || (agreed_gbk && margin >= 10))
        && (best.candidate != LegacyCandidate::Gbk || (!kana_overlap && !disputed));

    // Writable GBK requires high confidence, lossless GBK round-trip, and >= 4 non-ASCII bytes.
    if best.candidate == LegacyCandidate::Gbk
        && gbk_lossless
        && high_confidence
        && non_ascii_bytes >= 4
    {
        return DetectionOutcome {
            text: best.text.clone(),
            encoding: Encoding::Gbk,
            detected_legacy: Some(LegacyCandidate::Gbk),
            confidence: DetectionConfidence::High,
            read_only: false,
            warning: None,
            candidates: scores,
        };
    }

    // High-confidence unsupported legacy encoding (Shift_JIS, Big5, GB18030 4-byte,
    // EUC-JP, EUC-KR, Windows-1252): present readable preview, strictly read-only.
    if high_confidence && best.candidate != LegacyCandidate::Gbk {
        let label = best.candidate.label();
        return DetectionOutcome {
            text: best.text.clone(),
            encoding: Encoding::Utf8,
            detected_legacy: Some(best.candidate),
            confidence: DetectionConfidence::High,
            read_only: true,
            warning: Some(format!(
                "检测到 {label} 编码（暂不支持直接写回），已进入只读预览"
            )),
            candidates: scores,
        };
    }

    // Ambiguous or low-confidence bytes: never guess a writable encoding.
    let (confidence, preview_text, warning) = if best.score >= 50 {
        (
            DetectionConfidence::Ambiguous,
            best.text.clone(),
            "文件编码存在歧义，已进入只读预览".to_owned(),
        )
    } else {
        (
            DetectionConfidence::Corrupt,
            String::from_utf8_lossy(bytes).into_owned(),
            "文件编码可疑，已进入只读预览".to_owned(),
        )
    };
    DetectionOutcome {
        text: preview_text,
        encoding: Encoding::Utf8,
        detected_legacy: (confidence == DetectionConfidence::Ambiguous).then_some(best.candidate),
        confidence,
        read_only: true,
        warning: Some(warning),
        candidates: scores,
    }
}

fn candidate_priority(c: LegacyCandidate) -> u8 {
    match c {
        LegacyCandidate::Gbk => 0,
        LegacyCandidate::Gb18030 => 1,
        LegacyCandidate::ShiftJis => 2,
        LegacyCandidate::Big5 => 3,
        LegacyCandidate::EucJp => 4,
        LegacyCandidate::EucKr => 5,
        LegacyCandidate::Windows1252 => 6,
    }
}

fn evaluate_candidate(bytes: &[u8], candidate: LegacyCandidate) -> Option<EvaluatedCandidate> {
    let enc = candidate.encoding_rs();
    let (text, had_errors) = enc.decode_without_bom_handling(bytes);
    if had_errors {
        return None;
    }
    let (reencoded, _, encode_errors) = enc.encode(&text);
    if encode_errors || reencoded.as_ref() != bytes {
        return None;
    }
    if text.contains('\0') || has_excessive_c0_controls(&text) {
        return None;
    }
    let prefix = bytes.iter().position(|b| !b.is_ascii())?;
    let score = score_candidate(&bytes[prefix..], &text[prefix..], candidate)?;
    Some(EvaluatedCandidate {
        candidate,
        text: text.into_owned(),
        score,
    })
}

fn decode_utf16(bytes: &[u8], little: bool) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let words: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16(&words).ok()
}

fn has_excessive_c0_controls(text: &str) -> bool {
    let mut total = 0usize;
    let mut bad = 0usize;
    for ch in text.chars().take(SCORE_SAMPLE_LIMIT) {
        total += 1;
        let cp = ch as u32;
        if cp < 0x20 && !matches!(ch, '\t' | '\n' | '\r' | '\x0C') {
            bad += 1;
        }
        if cp == 0x7F {
            bad += 1;
        }
    }
    if bad == 0 {
        return false;
    }
    total < 64 || bad * 20 > total
}

fn score_candidate(bytes: &[u8], text: &str, candidate: LegacyCandidate) -> Option<i64> {
    match candidate {
        LegacyCandidate::Gbk => score_gbk_family(bytes, text, false),
        LegacyCandidate::Gb18030 => score_gbk_family(bytes, text, true),
        LegacyCandidate::ShiftJis => score_shift_jis(bytes, text),
        LegacyCandidate::Big5 => score_big5(bytes, text),
        LegacyCandidate::EucJp => score_euc_jp(bytes, text),
        LegacyCandidate::EucKr => score_euc_kr(bytes, text),
        LegacyCandidate::Windows1252 => score_windows1252(bytes, text),
    }
}

fn is_pua(ch: char) -> bool {
    matches!(ch as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

fn is_common_cjk_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}' // ideographic space
            | '、' | '。' | '〈' | '〉' | '《' | '》' | '「' | '」' | '『' | '』'
            | '【' | '】' | '〔' | '〕' | '・' | 'ー' | '々'
            | '‘' | '’' | '“' | '”' | '—' | '–' | '…' | '·'
            | '！' | '（' | '）' | '，' | '．' | '：' | '；' | '？' | '～'
            | '０'..='９' | 'Ａ'..='Ｚ' | 'ａ'..='ｚ'
    )
}

fn is_big5_level1_bytes(b0: u8, b1: u8) -> bool {
    let valid_trail = (0x40..=0x7E).contains(&b1) || (0xA1..=0xFE).contains(&b1);
    ((0xA4..=0xC5).contains(&b0) && valid_trail) || (b0 == 0xC6 && (0x40..=0x7E).contains(&b1))
}

/// Checks whether a CJK Unified Ideograph belongs to the 5,401-character Big5 Level 1
/// common Traditional Chinese character set (using `encoding_rs::BIG5` with zero extra tables).
fn is_common_traditional_hanzi(ch: char) -> bool {
    if !('\u{4E00}'..='\u{9FFF}').contains(&ch) {
        return false;
    }
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let (encoded, _, had_errors) = BIG5.encode(s);
    !had_errors && encoded.len() == 2 && is_big5_level1_bytes(encoded[0], encoded[1])
}

fn score_gbk_family(bytes: &[u8], text: &str, is_gb18030: bool) -> Option<i64> {
    let mut total_points: i64 = 0;
    let mut non_ascii_bytes: i64 = 0;
    let mut i = 0usize;
    let limit = bytes.len().min(SCORE_SAMPLE_LIMIT);

    for ch in text.chars() {
        if i >= limit {
            break;
        }
        if ch.is_ascii() {
            i += 1;
            continue;
        }
        let b0 = bytes[i];
        if b0 == 0x80 {
            // Single-byte Euro sign in GBK/GB18030.
            total_points += 55;
            non_ascii_bytes += 1;
            i += 1;
            continue;
        }
        if is_gb18030
            && i + 3 < bytes.len()
            && (0x81..=0xFE).contains(&b0)
            && (0x30..=0x39).contains(&bytes[i + 1])
        {
            // 4-byte GB18030 sequence.
            let per_byte = if is_pua(ch) || ch.is_control() {
                -40
            } else if matches!(
                ch as u32,
                0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x20000..=0x2FA1F
            ) {
                88
            } else {
                60
            };
            total_points += per_byte * 4;
            non_ascii_bytes += 4;
            i += 4;
            continue;
        }
        if i + 1 >= bytes.len() {
            return None;
        }
        let b1 = bytes[i + 1];
        let per_byte = if is_pua(ch) {
            -40
        } else if (0xB0..=0xD7).contains(&b0)
            && (0xA1..=0xFE).contains(&b1)
            && !(b0 == 0xD7 && b1 >= 0xFA)
        {
            // GB2312 Level 1: 3,755 most frequent Chinese Hanzi.
            95
        } else if (0xA1..=0xA3).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
            if is_common_cjk_punct(ch) { 92 } else { 45 }
        } else if is_common_traditional_hanzi(ch) {
            // GBK/3, GBK/4, or GB2312 Level 2 common Traditional Chinese Hanzi
            // (e.g. 體, 測, 試, 檔, 國, 學, 語).
            92
        } else if (0xD8..=0xF7).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
            // GB2312 Level 2 secondary/less common Hanzi.
            25
        } else if (0xA4..=0xA9).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
            // Kana, Greek, Cyrillic, Pinyin, box-drawing inside GB2312 symbol rows.
            30
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            // Rare GBK/3 or GBK/4 extension Hanzi outside both GB2312 L1 and Big5 L1.
            15
        } else {
            25
        };
        total_points += per_byte * 2;
        non_ascii_bytes += 2;
        i += 2;
    }

    (non_ascii_bytes > 0).then(|| total_points / non_ascii_bytes)
}

fn score_big5(bytes: &[u8], text: &str) -> Option<i64> {
    let mut total_points: i64 = 0;
    let mut non_ascii_bytes: i64 = 0;
    let mut i = 0usize;
    let limit = bytes.len().min(SCORE_SAMPLE_LIMIT);

    for ch in text.chars() {
        if i >= limit {
            break;
        }
        if ch.is_ascii() {
            i += 1;
            continue;
        }
        if i + 1 >= bytes.len() {
            return None;
        }
        let b0 = bytes[i];
        let b1 = bytes[i + 1];
        let per_byte = if is_pua(ch) {
            -40
        } else if is_big5_level1_bytes(b0, b1) {
            // Big5 Level 1: 5,401 most frequent Traditional Chinese Hanzi.
            95
        } else if (0xA1..=0xA3).contains(&b0) {
            if is_common_cjk_punct(ch) { 92 } else { 40 }
        } else if (0xC9..=0xF9).contains(&b0) {
            // Big5 Level 2 rare Traditional Hanzi.
            25
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            // HKSCS / extension ideographs.
            45
        } else {
            20
        };
        total_points += per_byte * 2;
        non_ascii_bytes += 2;
        i += 2;
    }

    (non_ascii_bytes > 0).then(|| total_points / non_ascii_bytes)
}

fn is_sjis_halfwidth_katakana(ch: char) -> bool {
    ('\u{FF61}'..='\u{FF9F}').contains(&ch)
}

fn is_sjis_voiceable_dakuten(ch: char) -> bool {
    matches!(
        ch,
        'ｶ' | 'ｷ'
            | 'ｸ'
            | 'ｹ'
            | 'ｺ'
            | 'ｻ'
            | 'ｼ'
            | 'ｽ'
            | 'ｾ'
            | 'ｿ'
            | 'ﾀ'
            | 'ﾁ'
            | 'ﾂ'
            | 'ﾃ'
            | 'ﾄ'
            | 'ﾊ'
            | 'ﾋ'
            | 'ﾌ'
            | 'ﾍ'
            | 'ﾎ'
            | 'ｳ'
    )
}

fn is_sjis_voiceable_handakuten(ch: char) -> bool {
    matches!(ch, 'ﾊ' | 'ﾋ' | 'ﾌ' | 'ﾍ' | 'ﾎ')
}

fn is_sjis_level1_kanji(b0: u8, b1: u8) -> bool {
    let code = u16::from_be_bytes([b0, b1]);
    (0x889F..=0x9872).contains(&code)
}

fn is_fullwidth_kana(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | '\u{30FC}')
}

fn score_shift_jis(bytes: &[u8], text: &str) -> Option<i64> {
    let mut total_points: i64 = 0;
    let mut non_ascii_bytes: i64 = 0;
    let mut i = 0usize;
    let limit = bytes.len().min(SCORE_SAMPLE_LIMIT);

    let mut has_fullwidth_kana = false;
    let mut hwk_count = 0usize;
    let mut non_hwk_non_ascii_count = 0usize;
    let mut valid_voiced_or_prolonged = 0usize;
    let mut invalid_hwk_marks = 0usize;
    let mut open_hwk_brackets = 0i32;
    let mut unmatched_hwk_brackets = 0usize;
    let mut l1_kanji_bytes = 0i64;
    let mut hwk_kanji_transitions = 0i64;

    let mut prev_char: Option<char> = None;
    let mut prev_was_hwk = false;
    let mut prev_was_kanji = false;

    for ch in text.chars() {
        if i >= limit {
            break;
        }
        let b0 = bytes[i];
        if b0 < 0x80 {
            prev_char = Some(ch);
            prev_was_hwk = false;
            prev_was_kanji = false;
            i += 1;
            continue;
        }
        if (0xA1..=0xDF).contains(&b0) {
            // 1-byte Halfwidth Katakana.
            hwk_count += 1;
            if prev_was_kanji {
                hwk_kanji_transitions += 1;
            }
            let pts = match ch {
                'ﾞ' => {
                    if prev_char.is_some_and(is_sjis_voiceable_dakuten) {
                        valid_voiced_or_prolonged += 1;
                        120
                    } else {
                        invalid_hwk_marks += 1;
                        -60
                    }
                }
                'ﾟ' => {
                    if prev_char.is_some_and(is_sjis_voiceable_handakuten) {
                        valid_voiced_or_prolonged += 1;
                        120
                    } else {
                        invalid_hwk_marks += 1;
                        -60
                    }
                }
                'ｰ' => {
                    if prev_char.is_some_and(|p| ('ｦ'..='ﾝ').contains(&p) || p == 'ﾞ' || p == 'ﾟ')
                    {
                        valid_voiced_or_prolonged += 1;
                        95
                    } else {
                        invalid_hwk_marks += 1;
                        -50
                    }
                }
                '｢' => {
                    open_hwk_brackets += 1;
                    65
                }
                '｣' => {
                    if open_hwk_brackets > 0 {
                        open_hwk_brackets -= 1;
                        65
                    } else {
                        unmatched_hwk_brackets += 1;
                        -30
                    }
                }
                '｡' | '､' | '･' => 60,
                'ｧ' | 'ｨ' | 'ｩ' | 'ｪ' | 'ｫ' | 'ｬ' | 'ｭ' | 'ｮ' | 'ｯ' => {
                    if prev_char.is_some_and(|p| ('ｦ'..='ﾝ').contains(&p) || p == 'ﾞ' || p == 'ﾟ')
                    {
                        55
                    } else {
                        invalid_hwk_marks += 1;
                        -25
                    }
                }
                _ if is_sjis_halfwidth_katakana(ch) => 72,
                _ => -40,
            };
            total_points += pts;
            non_ascii_bytes += 1;
            prev_char = Some(ch);
            prev_was_hwk = true;
            prev_was_kanji = false;
            i += 1;
            continue;
        }
        if i + 1 >= bytes.len() {
            return None;
        }
        let b1 = bytes[i + 1];
        non_hwk_non_ascii_count += 1;
        let is_kanji = ('\u{4E00}'..='\u{9FFF}').contains(&ch);
        if is_kanji && prev_was_hwk {
            hwk_kanji_transitions += 1;
        }
        let per_byte = if is_pua(ch) {
            -40
        } else if is_fullwidth_kana(ch) {
            has_fullwidth_kana = true;
            105
        } else if is_common_cjk_punct(ch) {
            92
        } else if is_sjis_level1_kanji(b0, b1) {
            l1_kanji_bytes += 2;
            82
        } else if is_kanji {
            // JIS Level 2 rare Kanji.
            22
        } else {
            25
        };
        total_points += per_byte * 2;
        non_ascii_bytes += 2;
        prev_char = Some(ch);
        prev_was_hwk = false;
        prev_was_kanji = is_kanji;
        i += 2;
    }

    if non_ascii_bytes == 0 {
        return None;
    }

    if open_hwk_brackets > 0 {
        unmatched_hwk_brackets += open_hwk_brackets as usize;
    }
    total_points -= (unmatched_hwk_brackets as i64) * 35;
    total_points -= hwk_kanji_transitions * 40;

    // Boost JIS Level 1 Kanji when genuine Japanese fullwidth kana is also present.
    if has_fullwidth_kana {
        total_points += l1_kanji_bytes * 10;
    }

    // Pure halfwidth-katakana run with valid Japanese voicing/prolonged marks gets a
    // coherence bonus so genuine halfwidth katakana (e.g. "ﾆﾎﾝｺﾞﾃｽﾄ") clearly separates
    // from accidental GBK Level-2 mojibake.
    if hwk_count >= 4
        && non_hwk_non_ascii_count == 0
        && invalid_hwk_marks == 0
        && unmatched_hwk_brackets == 0
        && valid_voiced_or_prolonged > 0
    {
        total_points += (hwk_count as i64) * 10;
    }

    Some(total_points / non_ascii_bytes)
}

fn score_euc_jp(bytes: &[u8], text: &str) -> Option<i64> {
    let mut total_points: i64 = 0;
    let mut non_ascii_bytes: i64 = 0;
    let mut i = 0usize;
    let limit = bytes.len().min(SCORE_SAMPLE_LIMIT);
    let mut has_kana = false;
    let mut l1_kanji_bytes: i64 = 0;

    for ch in text.chars() {
        if i >= limit {
            break;
        }
        let b0 = bytes[i];
        if b0 < 0x80 {
            i += 1;
            continue;
        }
        if b0 == 0x8E {
            if i + 1 >= bytes.len() {
                return None;
            }
            has_kana = true;
            total_points += 85 * 2;
            non_ascii_bytes += 2;
            i += 2;
            continue;
        }
        if b0 == 0x8F {
            if i + 2 >= bytes.len() {
                return None;
            }
            total_points += 15 * 3;
            non_ascii_bytes += 3;
            i += 3;
            continue;
        }
        if i + 1 >= bytes.len() {
            return None;
        }
        let per_byte = if is_pua(ch) {
            -40
        } else if b0 == 0xA4 || b0 == 0xA5 {
            has_kana = true;
            105
        } else if b0 == 0xA1 && is_common_cjk_punct(ch) {
            88
        } else if (0xB0..=0xCF).contains(&b0) {
            l1_kanji_bytes += 2;
            72
        } else if (0xD0..=0xF4).contains(&b0) {
            20
        } else {
            25
        };
        total_points += per_byte * 2;
        non_ascii_bytes += 2;
        i += 2;
    }

    if non_ascii_bytes == 0 {
        return None;
    }
    if has_kana {
        total_points += l1_kanji_bytes * 20;
    }
    Some(total_points / non_ascii_bytes)
}

fn score_euc_kr(bytes: &[u8], text: &str) -> Option<i64> {
    let mut total_points: i64 = 0;
    let mut non_ascii_bytes: i64 = 0;
    let mut hangul_bytes: i64 = 0;
    let mut hanja_bytes: i64 = 0;
    let mut i = 0usize;
    let limit = bytes.len().min(SCORE_SAMPLE_LIMIT);

    for ch in text.chars() {
        if i >= limit {
            break;
        }
        let b0 = bytes[i];
        if b0 < 0x80 {
            i += 1;
            continue;
        }
        if i + 1 >= bytes.len() {
            return None;
        }
        let b1 = bytes[i + 1];
        let per_byte = if is_pua(ch) {
            -40
        } else if (0xB0..=0xC8).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
            // KS X 1001 common Hangul syllables.
            hangul_bytes += 2;
            98
        } else if (0xCA..=0xFD).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
            // KS X 1001 Hanja.
            hanja_bytes += 2;
            35
        } else if (0xA1..=0xA3).contains(&b0) && is_common_cjk_punct(ch) {
            80
        } else if ('\u{AC00}'..='\u{D7A3}').contains(&ch) {
            // CP949 extended (rare) Hangul syllable.
            20
        } else {
            20
        };
        total_points += per_byte * 2;
        non_ascii_bytes += 2;
        i += 2;
    }

    if non_ascii_bytes == 0 {
        return None;
    }
    // Genuine Korean text is overwhelmingly Hangul (>= 80%); heavy Hanja mixing
    // is a strong signal of GB2312/GBK bytes decoded as EUC-KR.
    if hangul_bytes >= hanja_bytes * 4 && hangul_bytes > 0 {
        total_points += hanja_bytes * 35;
    }
    Some(total_points / non_ascii_bytes)
}

fn is_common_latin1_lower(ch: char) -> bool {
    matches!(
        ch,
        'à' | 'á'
            | 'â'
            | 'ã'
            | 'ä'
            | 'å'
            | 'æ'
            | 'ç'
            | 'è'
            | 'é'
            | 'ê'
            | 'ë'
            | 'ì'
            | 'í'
            | 'î'
            | 'ï'
            | 'ñ'
            | 'ò'
            | 'ó'
            | 'ô'
            | 'õ'
            | 'ö'
            | 'ø'
            | 'ù'
            | 'ú'
            | 'û'
            | 'ü'
            | 'ý'
            | 'ÿ'
            | 'ß'
            | 'œ'
            | 'š'
            | 'ž'
    )
}

fn is_common_latin1_upper(ch: char) -> bool {
    matches!(
        ch,
        'À' | 'Á'
            | 'Â'
            | 'Ã'
            | 'Ä'
            | 'Å'
            | 'Æ'
            | 'Ç'
            | 'È'
            | 'É'
            | 'Ê'
            | 'Ë'
            | 'Ì'
            | 'Í'
            | 'Î'
            | 'Ï'
            | 'Ñ'
            | 'Ò'
            | 'Ó'
            | 'Ô'
            | 'Õ'
            | 'Ö'
            | 'Ø'
            | 'Ù'
            | 'Ú'
            | 'Û'
            | 'Ü'
            | 'Ý'
            | 'Ÿ'
            | 'Œ'
            | 'Š'
            | 'Ž'
    )
}

fn is_common_win1252_punct(ch: char) -> bool {
    matches!(
        ch,
        '€' | '‘'
            | '’'
            | '“'
            | '”'
            | '–'
            | '—'
            | '…'
            | '«'
            | '»'
            | '£'
            | '¥'
            | '©'
            | '®'
            | '°'
            | '·'
            | '§'
            | '¡'
            | '¿'
            | '\u{00A0}'
            | '•'
            | '™'
    )
}

fn score_windows1252(bytes: &[u8], text: &str) -> Option<i64> {
    let sample_len = bytes.len().min(SCORE_SAMPLE_LIMIT);
    let chars: Vec<char> = text.chars().take(sample_len).collect();
    if chars.len() != sample_len {
        return None;
    }

    // Disqualify immediately on any C1 control code (0x81, 0x8D, 0x8F, 0x90, 0x9D in CP1252).
    if chars
        .iter()
        .any(|&c| ('\u{0080}'..='\u{009F}').contains(&c))
    {
        return None;
    }

    let mut total_points: i64 = 0;
    let mut non_ascii_bytes: i64 = 0;
    let mut non_ws_bytes: i64 = 0;
    let mut run_count: i64 = 0;
    let mut i = 0usize;

    while i < sample_len {
        let b = bytes[i];
        if b < 0x80 {
            if !b.is_ascii_whitespace() {
                non_ws_bytes += 1;
            }
            i += 1;
            continue;
        }
        let run_start = i;
        while i < sample_len && bytes[i] >= 0x80 {
            i += 1;
        }
        let run_end = i;
        let run_len = run_end - run_start;
        run_count += 1;
        non_ascii_bytes += run_len as i64;
        non_ws_bytes += run_len as i64;

        let prev = run_start.checked_sub(1).map(|idx| chars[idx]);
        let next = chars.get(run_end).copied();
        let prev_ascii_alpha = prev.is_some_and(|c| c.is_ascii_alphabetic());
        let next_ascii_alpha = next.is_some_and(|c| c.is_ascii_alphabetic());
        let prev_word_boundary =
            prev.is_none_or(|c| c.is_ascii_whitespace() || c.is_ascii_punctuation());

        if run_len >= 3 {
            total_points -= (run_len as i64) * 60;
        } else if run_len == 2 {
            let c0 = chars[run_start];
            let c1 = chars[run_start + 1];
            if is_common_latin1_lower(c0)
                && is_common_latin1_lower(c1)
                && (prev_ascii_alpha || next_ascii_alpha)
            {
                total_points += 35 * 2;
            } else if is_common_win1252_punct(c0) && is_common_win1252_punct(c1) {
                total_points += 40 * 2;
            } else {
                total_points -= 40 * 2;
            }
        } else {
            let ch = chars[run_start];
            let pts = if is_common_latin1_lower(ch) {
                if prev_ascii_alpha || next_ascii_alpha {
                    92
                } else {
                    78
                }
            } else if is_common_latin1_upper(ch) {
                if prev_word_boundary && next.is_some_and(|c| c.is_ascii_lowercase()) {
                    88
                } else {
                    -15
                }
            } else if is_common_win1252_punct(ch) {
                86
            } else {
                -45
            };
            total_points += pts;
        }
    }

    if non_ascii_bytes == 0 {
        return None;
    }

    let mut score = total_points / non_ascii_bytes;
    // Genuine Windows-1252 text is predominantly ASCII with mostly single-byte high runs.
    if non_ws_bytes > 0
        && non_ascii_bytes * 5 > non_ws_bytes * 2
        && non_ascii_bytes >= run_count * 2
    {
        score -= 40;
    }
    Some(score)
}
