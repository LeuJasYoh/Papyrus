use ropey::Rope;
use std::{
    collections::VecDeque,
    io::{self, Write},
    ops::Range,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};

pub const LARGE_THRESHOLD: u64 = 32 * 1024 * 1024;
pub const HISTORY_BUDGET: u64 = 64 * 1024 * 1024;
const BLOCK: u64 = 256 * 1024;
const UTF16_CHECKPOINT_STRIDE: usize = 8 * 1024;
const INDEX_BUDGET: usize = 24 * 1024 * 1024;
const UTF16_INDEX_BUDGET: usize = 2 * 1024 * 1024;
/// Maximum byte length of a coalesced adjacent `Added` piece.
const MAX_MERGED_ADDED_BYTES: u64 = 4096;
static NEXT_CONTENT_ID: AtomicU64 = AtomicU64::new(1);

fn content_id() -> u64 {
    NEXT_CONTENT_ID.fetch_add(1, Ordering::Relaxed)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BytePos(pub u64);

/// The provider must retain a stable generation for the entire lifetime of
/// this object, and signal changes to that generation through validate.
pub trait RangeSource: Send + Sync {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize>;
    fn validate(&self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
enum PieceOrigin {
    Original,
    Added(Arc<str>),
}

#[derive(Clone)]
struct Piece {
    origin: PieceOrigin,
    start: u64,
    len: u64,
    /// Cumulative byte offset of this piece's start in the document.
    doc_offset: u64,
    /// Known UTF-16 length of this piece when it can be determined cheaply.
    /// `None` only for an original piece before the sparse UTF-16 index exists.
    utf16_len: Option<u64>,
    /// Cumulative UTF-16 offset of this piece's start when all preceding pieces
    /// have known `utf16_len`.
    utf16_offset: Option<u64>,
}

#[derive(Clone)]
pub struct LargeText {
    source: Arc<dyn RangeSource>,
    pieces: Arc<Vec<Piece>>,
    len: u64,
    /// Sparse UTF-16 checkpoints of the pristine original generation, shared by
    /// every clone of this piece table (edits, undo/redo, frozen snapshots).
    original_index: Arc<OnceLock<Utf16Index>>,
}

impl LargeText {
    fn new(source: Arc<dyn RangeSource>) -> io::Result<Self> {
        source.validate()?;
        let len = source.len();
        let pieces = if len == 0 {
            Vec::new()
        } else {
            vec![Piece {
                origin: PieceOrigin::Original,
                start: 0,
                len,
                doc_offset: 0,
                utf16_len: None,
                utf16_offset: None,
            }]
        };
        Ok(Self {
            source,
            pieces: Arc::new(pieces),
            len,
            original_index: Arc::new(OnceLock::new()),
        })
    }

    /// Binary search for the first piece whose end (`doc_offset + len`) is `> pos`.
    fn piece_index_at(&self, pos: u64) -> usize {
        self.pieces
            .partition_point(|piece| piece.doc_offset + piece.len <= pos)
    }

    fn read_bytes(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        self.source.validate()?;
        let length = usize::try_from(range.end - range.start)
            .map_err(|_| invalid("range exceeds address space"))?;
        if length == 0 {
            return Ok(Vec::new());
        }
        let mut output = Vec::with_capacity(length);
        let first = self.piece_index_at(range.start);
        for piece in &self.pieces[first..] {
            let position = piece.doc_offset;
            if position >= range.end {
                break;
            }
            let end = position + piece.len;
            let start = range.start.max(position) - position + piece.start;
            let count = (range.end.min(end) - range.start.max(position)) as usize;
            match &piece.origin {
                PieceOrigin::Original => {
                    let previous_size = output.len();
                    output.resize(previous_size + count, 0);
                    let mut read = 0;
                    while read < count {
                        let n = self
                            .source
                            .read_at(start + read as u64, &mut output[previous_size + read..])?;
                        if n == 0 || n > count - read {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "original generation changed or ended unexpectedly",
                            ));
                        }
                        read += n;
                    }
                }
                PieceOrigin::Added(text) => {
                    output.extend_from_slice(
                        &text.as_bytes()[start as usize..start as usize + count],
                    );
                }
            }
        }
        self.source.validate()?;
        Ok(output)
    }

    fn try_merge_pieces(left: &mut Piece, right: &Piece) -> bool {
        match (&left.origin, &right.origin) {
            (PieceOrigin::Original, PieceOrigin::Original)
                if left.start + left.len == right.start =>
            {
                left.len += right.len;
                left.utf16_len = match (left.utf16_len, right.utf16_len) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
                true
            }
            (PieceOrigin::Added(a), PieceOrigin::Added(b))
                if Arc::ptr_eq(a, b) && left.start + left.len == right.start =>
            {
                left.len += right.len;
                left.utf16_len = match (left.utf16_len, right.utf16_len) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
                true
            }
            (PieceOrigin::Added(a), PieceOrigin::Added(b))
                if left.len + right.len <= MAX_MERGED_ADDED_BYTES =>
            {
                let a_slice = &a[left.start as usize..(left.start + left.len) as usize];
                let b_slice = &b[right.start as usize..(right.start + right.len) as usize];
                let mut combined = String::with_capacity(a_slice.len() + b_slice.len());
                combined.push_str(a_slice);
                combined.push_str(b_slice);
                left.origin = PieceOrigin::Added(Arc::from(combined));
                left.start = 0;
                left.len += right.len;
                left.utf16_len = match (left.utf16_len, right.utf16_len) {
                    (Some(u1), Some(u2)) => Some(u1 + u2),
                    _ => None,
                };
                true
            }
            _ => false,
        }
    }

    fn replace(&mut self, range: Range<u64>, text: &str) -> io::Result<()> {
        let deleted = range.end - range.start;
        if deleted == 0 && text.is_empty() {
            return Ok(());
        }
        let has_utf16_index = self.original_index().is_some();

        // Locate the minimal span of pieces affected by `range.start..range.end`.
        // Include one neighbor on each side so adjacent pieces can coalesce without
        // scanning or cloning the rest of the table.
        let mut splice_start = if range.start == 0 {
            0
        } else {
            self.piece_index_at(range.start)
        };
        let mut splice_end = if range.end == self.len {
            self.pieces.len()
        } else {
            let idx = self.piece_index_at(range.end);
            if idx < self.pieces.len() && self.pieces[idx].doc_offset < range.end {
                idx + 1
            } else {
                idx
            }
        };
        splice_start = splice_start.saturating_sub(1);
        if splice_end < self.pieces.len() {
            splice_end += 1;
        }

        let mut replacement: Vec<Piece> = Vec::with_capacity(5);
        for piece in &self.pieces[splice_start..splice_end] {
            let p_start = piece.doc_offset;
            let p_end = p_start + piece.len;
            if p_start < range.start {
                let keep_end = range.start.min(p_end) - p_start;
                replacement.push(self.slice_piece(piece, 0, keep_end)?);
            }
        }
        if !text.is_empty() {
            replacement.push(Piece {
                origin: PieceOrigin::Added(Arc::from(text)),
                start: 0,
                len: text.len() as u64,
                doc_offset: range.start,
                utf16_len: Some(text.encode_utf16().count() as u64),
                utf16_offset: None,
            });
        }
        for piece in &self.pieces[splice_start..splice_end] {
            let p_start = piece.doc_offset;
            let p_end = p_start + piece.len;
            if p_end > range.end {
                let keep_start = range.end.max(p_start) - p_start;
                replacement.push(self.slice_piece(piece, keep_start, piece.len)?);
            }
        }

        // Coalesce adjacent pieces within this small local replacement window.
        let mut merged: Vec<Piece> = Vec::with_capacity(replacement.len());
        for piece in replacement {
            if let Some(last) = merged.last_mut()
                && Self::try_merge_pieces(last, &piece)
            {
                continue;
            }
            merged.push(piece);
        }

        let new_len = self.len - deleted + text.len() as u64;
        let base_doc_offset = if splice_start == 0 {
            0
        } else {
            let prev = &self.pieces[splice_start - 1];
            prev.doc_offset + prev.len
        };

        // Determine if we can maintain cumulative UTF-16 offsets incrementally.
        let mut utf16_cursor: Option<u64> = if has_utf16_index {
            if splice_start == 0 {
                Some(0)
            } else {
                let prev = &self.pieces[splice_start - 1];
                match (prev.utf16_offset, prev.utf16_len) {
                    (Some(off), Some(u)) => Some(off + u),
                    _ => None,
                }
            }
        } else {
            None
        };

        let mut doc_cursor = base_doc_offset;
        for piece in &mut merged {
            piece.doc_offset = doc_cursor;
            doc_cursor += piece.len;
            if let Some(u_off) = utf16_cursor {
                if let Some(u_len) = piece.utf16_len {
                    piece.utf16_offset = Some(u_off);
                    utf16_cursor = Some(u_off + u_len);
                } else {
                    piece.utf16_offset = None;
                    utf16_cursor = None;
                }
            } else {
                piece.utf16_offset = None;
            }
        }

        let suffix_start = splice_start + merged.len();
        let pieces_mut = Arc::make_mut(&mut self.pieces);
        if merged.len() == splice_end - splice_start {
            for (slot, piece) in pieces_mut[splice_start..splice_end].iter_mut().zip(merged) {
                *slot = piece;
            }
        } else {
            pieces_mut.splice(splice_start..splice_end, merged);
        }

        // Update cumulative byte & UTF-16 offsets only for the suffix after the edit.
        for piece in &mut pieces_mut[suffix_start..] {
            piece.doc_offset = doc_cursor;
            doc_cursor += piece.len;
            if let Some(u_off) = utf16_cursor {
                if let Some(u_len) = piece.utf16_len {
                    piece.utf16_offset = Some(u_off);
                    utf16_cursor = Some(u_off + u_len);
                } else {
                    piece.utf16_offset = None;
                    utf16_cursor = None;
                }
            } else {
                piece.utf16_offset = None;
            }
        }

        self.len = new_len;
        Ok(())
    }

    /// True when the pieces still describe the complete, unmodified original
    /// source, so a scan of this content maps original absolute offsets.
    fn is_pristine(&self) -> bool {
        if self.len != self.source.len() {
            return false;
        }
        match self.pieces.as_slice() {
            [] => self.len == 0,
            [piece] => {
                matches!(piece.origin, PieceOrigin::Original)
                    && piece.start == 0
                    && piece.len == self.len
            }
            _ => false,
        }
    }

    /// The sparse UTF-16 checkpoints of the pristine original generation, when
    /// installed and still matching the current source length.
    fn original_index(&self) -> Option<&Utf16Index> {
        self.original_index
            .get()
            .filter(|index| index.bytes == self.source.len())
    }

    /// Install checkpoints built from a full scan of the pristine original.
    /// Only the original generation is eligible; the first install wins and no
    /// later content index may overwrite it.
    fn install_original_index(&self, index: Utf16Index) -> io::Result<()> {
        if !self.is_pristine() {
            return Ok(());
        }
        self.source.validate()?;
        if self.source.len() != index.bytes || self.len != index.bytes {
            return Err(invalid("original generation changed during indexing"));
        }
        let _ = self.original_index.set(index);
        Ok(())
    }

    /// Slice a piece, resolving the UTF-16 length of the sub-range. A complete
    /// piece reuses its known length; an added piece counts its substring; an
    /// original piece uses the checkpoints plus a bounded local read.
    fn slice_piece(&self, piece: &Piece, start: u64, end: u64) -> io::Result<Piece> {
        let utf16_len = if start == 0 && end == piece.len {
            self.piece_units_opt(piece)?
        } else {
            match &piece.origin {
                PieceOrigin::Added(text) => {
                    let s = (piece.start + start) as usize;
                    let e = (piece.start + end) as usize;
                    let sub = text
                        .get(s..e)
                        .ok_or_else(|| invalid("added piece slice out of bounds"))?;
                    Some(sub.encode_utf16().count() as u64)
                }
                PieceOrigin::Original => match self.original_index() {
                    Some(index) => Some(index.range_units(
                        self.source.as_ref(),
                        piece.start + start,
                        piece.start + end,
                    )?),
                    None => None,
                },
            }
        };
        Ok(Piece {
            origin: piece.origin.clone(),
            start: piece.start + start,
            len: end - start,
            doc_offset: piece.doc_offset + start,
            utf16_len,
            utf16_offset: None,
        })
    }

    /// Whole-piece UTF-16 length, reusing a known value when present.
    fn piece_units_opt(&self, piece: &Piece) -> io::Result<Option<u64>> {
        if let Some(units) = piece.utf16_len {
            return Ok(Some(units));
        }
        match &piece.origin {
            PieceOrigin::Added(text) => {
                let s = piece.start as usize;
                let e = (piece.start + piece.len) as usize;
                let sub = text
                    .get(s..e)
                    .ok_or_else(|| invalid("added piece out of bounds"))?;
                Ok(Some(sub.encode_utf16().count() as u64))
            }
            PieceOrigin::Original => match self.original_index() {
                Some(index) => Ok(Some(index.range_units(
                    self.source.as_ref(),
                    piece.start,
                    piece.start + piece.len,
                )?)),
                None => Ok(None),
            },
        }
    }

    fn piece_units(&self, piece: &Piece) -> io::Result<u64> {
        self.piece_units_opt(piece)?
            .ok_or_else(|| invalid("original source is not indexed"))
    }

    /// UTF-16 units in `piece[0..local_byte]`.
    fn piece_prefix_units(&self, piece: &Piece, local_byte: u64) -> io::Result<u64> {
        if local_byte == 0 {
            return Ok(0);
        }
        if local_byte == piece.len {
            return self.piece_units(piece);
        }
        match &piece.origin {
            PieceOrigin::Added(text) => {
                let s = piece.start as usize;
                let e = (piece.start + local_byte) as usize;
                let sub = text
                    .get(s..e)
                    .ok_or_else(|| invalid("added piece out of bounds"))?;
                Ok(sub.encode_utf16().count() as u64)
            }
            PieceOrigin::Original => {
                let index = self
                    .original_index()
                    .ok_or_else(|| invalid("original source is not indexed"))?;
                index.range_units(self.source.as_ref(), piece.start, piece.start + local_byte)
            }
        }
    }

    /// Byte offset within `piece` at `local_units` UTF-16 units from its start.
    fn piece_byte_at_units(
        &self,
        piece: &Piece,
        local_units: u64,
        whole_units: u64,
    ) -> io::Result<u64> {
        if local_units == 0 {
            return Ok(0);
        }
        if local_units == whole_units {
            return Ok(piece.len);
        }
        match &piece.origin {
            PieceOrigin::Added(text) => {
                let s = piece.start as usize;
                let e = (piece.start + piece.len) as usize;
                let sub = text
                    .get(s..e)
                    .ok_or_else(|| invalid("added piece out of bounds"))?;
                let mut units = 0u64;
                let mut byte = 0u64;
                for ch in sub.chars() {
                    if units == local_units {
                        return Ok(byte);
                    }
                    units += ch.len_utf16() as u64;
                    byte += ch.len_utf8() as u64;
                    if units > local_units {
                        return Err(invalid("UTF-16 position splits a surrogate pair"));
                    }
                }
                if units == local_units {
                    Ok(byte)
                } else {
                    Err(invalid("UTF-16 position out of bounds"))
                }
            }
            PieceOrigin::Original => {
                let index = self
                    .original_index()
                    .ok_or_else(|| invalid("original source is not indexed"))?;
                let base = index.prefix_units(self.source.as_ref(), piece.start)?;
                let absolute = index.byte_at_units(self.source.as_ref(), base + local_units)?;
                Ok(absolute - piece.start)
            }
        }
    }

    /// Deep byte->UTF-16 over an indexed large document: O(log P) binary search
    /// when cumulative UTF-16 offsets are populated, falling back to a piece walk.
    fn byte_to_utf16_indexed(&self, position: u64) -> io::Result<u64> {
        if position == 0 {
            return Ok(0);
        }
        let idx = self.piece_index_at(position);
        if let Some(piece) = self.pieces.get(idx) {
            if let Some(base_units) = piece.utf16_offset {
                return Ok(
                    base_units + self.piece_prefix_units(piece, position - piece.doc_offset)?
                );
            }
        } else if let Some(last) = self.pieces.last()
            && let (Some(base_units), Some(last_units)) = (last.utf16_offset, last.utf16_len)
        {
            return Ok(base_units + last_units);
        }
        let mut total = 0u64;
        let mut offset = 0u64;
        for piece in self.pieces.iter() {
            let end = offset + piece.len;
            if position <= end {
                return Ok(total + self.piece_prefix_units(piece, position - offset)?);
            }
            total += self.piece_units(piece)?;
            offset = end;
        }
        Ok(total)
    }

    /// Deep UTF-16->byte over an indexed large document: O(log P) binary search
    /// when cumulative UTF-16 offsets are populated, falling back to a piece walk.
    fn utf16_to_byte_indexed(&self, units: u64) -> io::Result<u64> {
        if units == 0 {
            return Ok(0);
        }
        if let Some(last) = self.pieces.last()
            && let (Some(last_off), Some(last_len)) = (last.utf16_offset, last.utf16_len)
        {
            let total_units = last_off + last_len;
            if units > total_units {
                return Err(invalid("UTF-16 position out of bounds"));
            }
            if units == total_units {
                return Ok(self.len);
            }
            let idx = self
                .pieces
                .partition_point(|p| p.utf16_offset.unwrap() + p.utf16_len.unwrap() <= units);
            let piece = &self.pieces[idx];
            let base_units = piece.utf16_offset.unwrap();
            let whole = piece.utf16_len.unwrap();
            let local_byte = self.piece_byte_at_units(piece, units - base_units, whole)?;
            return Ok(piece.doc_offset + local_byte);
        }
        let mut total = 0u64;
        let mut offset = 0u64;
        for piece in self.pieces.iter() {
            let end = offset + piece.len;
            let whole = self.piece_units(piece)?;
            if units <= total + whole {
                let local_byte = self.piece_byte_at_units(piece, units - total, whole)?;
                return Ok(offset + local_byte);
            }
            total += whole;
            offset = end;
        }
        if units == total {
            Ok(self.len)
        } else {
            Err(invalid("UTF-16 position out of bounds"))
        }
    }
}

/// Sparse UTF-16 checkpoints over the pristine original source. Each point is
/// `(absolute byte offset, cumulative UTF-16 units from the original start)`.
/// Points sit on UTF-8 boundaries; `points[0] == (0, 0)` and the terminal
/// `(bytes, units)` is always retained. Capacity is bounded by `UTF16_INDEX_BUDGET`
/// with power-of-two downsampling, mirroring `LineIndex`.
#[derive(Debug, Clone)]
struct Utf16Index {
    bytes: u64,
    units: u64,
    points: Vec<(u64, u64)>,
}

impl Utf16Index {
    fn floor_byte(&self, position: u64) -> (u64, u64) {
        let i = self.points.partition_point(|&(byte, _)| byte <= position);
        self.points[i - 1]
    }

    fn floor_units(&self, units: u64) -> (u64, u64) {
        let i = self.points.partition_point(|&(_, cum)| cum <= units);
        self.points[i - 1]
    }

    /// Cumulative UTF-16 units in `original[0..position]`.
    fn prefix_units(&self, source: &dyn RangeSource, position: u64) -> io::Result<u64> {
        if position > self.bytes {
            return Err(invalid("byte position out of bounds"));
        }
        if position == 0 {
            return Ok(0);
        }
        if position == self.bytes {
            return Ok(self.units);
        }
        let (byte, units) = self.floor_byte(position);
        if byte == position {
            return Ok(units);
        }
        Ok(units + count_units(source, byte, position)?)
    }

    /// UTF-16 units in `original[start..end]`.
    fn range_units(&self, source: &dyn RangeSource, start: u64, end: u64) -> io::Result<u64> {
        Ok(self.prefix_units(source, end)? - self.prefix_units(source, start)?)
    }

    /// Absolute byte offset where cumulative UTF-16 units equal `units`.
    fn byte_at_units(&self, source: &dyn RangeSource, units: u64) -> io::Result<u64> {
        if units > self.units {
            return Err(invalid("UTF-16 position out of bounds"));
        }
        if units == self.units {
            return Ok(self.bytes);
        }
        let (byte, cum) = self.floor_units(units);
        if cum == units {
            return Ok(byte);
        }
        find_byte(source, byte, cum, units, self.bytes)
    }
}

/// Read `original[from..to]` in bounded blocks, validating the generation.
fn read_original(source: &dyn RangeSource, from: u64, to: u64) -> io::Result<Vec<u8>> {
    source.validate()?;
    let length = usize::try_from(to - from).map_err(|_| invalid("range exceeds address space"))?;
    let mut output = vec![0u8; length];
    let mut offset = 0usize;
    while offset < length {
        let want = (length - offset).min(BLOCK as usize);
        let mut filled = 0;
        while filled < want {
            let n = source.read_at(
                from + (offset + filled) as u64,
                &mut output[offset + filled..offset + want],
            )?;
            if n == 0 || n > want - filled {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "original generation changed or ended unexpectedly",
                ));
            }
            filled += n;
        }
        offset += want;
    }
    source.validate()?;
    Ok(output)
}

/// Count UTF-16 units in `original[from..to]`; both ends are UTF-8 boundaries.
fn count_units(source: &dyn RangeSource, from: u64, to: u64) -> io::Result<u64> {
    if from == to {
        return Ok(0);
    }
    let bytes = read_original(source, from, to)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| malformed())?;
    Ok(text.chars().map(|ch| ch.len_utf16() as u64).sum())
}

/// Scan forward from `from` (cumulative units `base`) until `target` units,
/// reading bounded blocks and stopping early. Errors on surrogate splits,
/// invalid UTF-8, or running past `limit`.
fn find_byte(
    source: &dyn RangeSource,
    from: u64,
    base: u64,
    target: u64,
    limit: u64,
) -> io::Result<u64> {
    source.validate()?;
    let mut cumulative = base;
    let mut position = from;
    let mut carry: Vec<u8> = Vec::new();
    let mut carry_start = from;
    let mut buffer = vec![0u8; BLOCK as usize];
    while position < limit {
        if cumulative == target {
            source.validate()?;
            return Ok(carry_start);
        }
        let want = ((limit - position).min(BLOCK)) as usize;
        let mut filled = 0;
        while filled < want {
            let n = source.read_at(position + filled as u64, &mut buffer[filled..want])?;
            if n == 0 || n > want - filled {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "original generation changed or ended unexpectedly",
                ));
            }
            filled += n;
        }
        position += filled as u64;
        carry.extend_from_slice(&buffer[..filled]);
        let valid = match std::str::from_utf8(&carry) {
            Ok(_) => carry.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Err(malformed()),
        };
        let text = std::str::from_utf8(&carry[..valid]).map_err(|_| malformed())?;
        let mut consumed = 0usize;
        for ch in text.chars() {
            if cumulative == target {
                source.validate()?;
                return Ok(carry_start + consumed as u64);
            }
            cumulative += ch.len_utf16() as u64;
            consumed += ch.len_utf8();
            if cumulative > target {
                return Err(invalid("UTF-16 position splits a surrogate pair"));
            }
        }
        if cumulative == target {
            source.validate()?;
            return Ok(carry_start + valid as u64);
        }
        carry.drain(..valid);
        carry_start += valid as u64;
    }
    if cumulative == target {
        source.validate()?;
        return Ok(carry_start);
    }
    Err(invalid("UTF-16 position out of bounds"))
}

#[derive(Clone)]
pub enum Content {
    Rope(Rope),
    Large(Box<LargeText>),
}

impl Content {
    fn len(&self) -> u64 {
        match self {
            Self::Rope(rope) => rope.len_bytes() as u64,
            Self::Large(large) => large.len,
        }
    }

    fn validate(&self) -> io::Result<()> {
        if let Self::Large(large) = self {
            large.source.validate()?;
        }
        Ok(())
    }

    fn read_bytes(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        if range.start > range.end || range.end > self.len() {
            return Err(invalid("text range out of bounds"));
        }
        match self {
            Self::Rope(rope) => {
                let start = range.start as usize;
                let end = range.end as usize;
                let mut output = Vec::with_capacity(end - start);
                let start_char = rope.byte_to_char(start);
                let mut offset = rope.char_to_byte(start_char);
                for ch in rope.chars_at(start_char) {
                    if offset >= end {
                        break;
                    }
                    let mut buf = [0; 4];
                    let bytes = ch.encode_utf8(&mut buf).as_bytes();
                    let next = offset + bytes.len();
                    output.extend_from_slice(
                        &bytes[start.max(offset) - offset..end.min(next) - offset],
                    );
                    offset = next;
                }
                Ok(output)
            }
            Self::Large(large) => large.read_bytes(range),
        }
    }

    fn is_boundary(&self, pos: u64) -> io::Result<bool> {
        if pos > self.len() {
            return Ok(false);
        }
        if pos == 0 || pos == self.len() {
            return Ok(true);
        }
        Ok(self.read_bytes(pos..pos + 1)?[0] & 0xc0 != 0x80)
    }

    fn aligned_floor(&self, pos: u64) -> io::Result<u64> {
        for candidate in (pos.saturating_sub(3)..=pos).rev() {
            if self.is_boundary(candidate)? {
                return Ok(candidate);
            }
        }
        Err(malformed())
    }

    fn edit_boundary(&self, pos: u64) -> io::Result<bool> {
        if !self.is_boundary(pos)? {
            return Ok(false);
        }
        if pos > 0 && pos < self.len() {
            return Ok(self.read_bytes(pos - 1..pos + 1)? != b"\r\n");
        }
        Ok(true)
    }

    fn replace(&mut self, range: Range<u64>, text: &str) -> io::Result<()> {
        match self {
            Self::Rope(rope) => {
                let start = rope.byte_to_char(range.start as usize);
                let end = rope.byte_to_char(range.end as usize);
                rope.remove(start..end);
                rope.insert(start, text);
                Ok(())
            }
            Self::Large(large) => large.replace(range, text),
        }
    }
}

#[derive(Clone)]
pub struct Snapshot {
    content: Content,
    version: u64,
    id: u64,
}

impl Snapshot {
    pub fn len(&self) -> u64 {
        self.content.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn content_id(&self) -> u64 {
        self.id
    }

    pub fn is_large(&self) -> bool {
        matches!(self.content, Content::Large(_))
    }

    pub fn read(&self, range: Range<u64>) -> io::Result<String> {
        if range.start > range.end
            || !self.content.is_boundary(range.start)?
            || !self.content.is_boundary(range.end)?
        {
            return Err(invalid("range splits a character or exceeds the document"));
        }
        String::from_utf8(self.content.read_bytes(range)?).map_err(|_| malformed())
    }

    /// Trim partial characters at either edge of a bounded view window.
    pub fn read_window(&self, mut range: Range<u64>) -> io::Result<(Range<u64>, String)> {
        if range.start > range.end || range.end > self.len() {
            return Err(invalid("text range out of bounds"));
        }
        let original = range.start;
        while range.start < range.end && !self.content.is_boundary(range.start)? {
            range.start += 1;
            if range.start - original > 3 {
                return Err(malformed());
            }
        }
        range.end = self.content.aligned_floor(range.end)?;
        if range.start > range.end {
            range.start = range.end;
        }
        if !self.content.is_boundary(range.start)? {
            range.start = self.content.aligned_floor(range.start)?;
            range.end = range.start;
        }
        let text = self.read(range.clone())?;
        Ok((range, text))
    }

    pub fn prefix(&self, max_bytes: u64) -> io::Result<String> {
        let end = self.content.aligned_floor(self.len().min(max_bytes))?;
        self.read(0..end)
    }

    /// Stream UTF-8 using bounded, complete-character chunks.
    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        self.visit_chunks(|_, chunk| writer.write_all(chunk.as_bytes()))?;
        self.content.validate()
    }

    fn visit_chunks(&self, mut visit: impl FnMut(u64, &str) -> io::Result<()>) -> io::Result<()> {
        let mut offset = 0;
        while offset < self.len() {
            let end = self
                .content
                .aligned_floor((offset + BLOCK).min(self.len()))?;
            if end == offset {
                return Err(malformed());
            }
            let text = self.read(offset..end)?;
            visit(offset, &text)?;
            offset = end;
        }
        self.content.validate()
    }

    pub fn byte_to_utf16(&self, position: u64) -> io::Result<u64> {
        if !self.content.edit_boundary(position)? {
            return Err(invalid("position splits a character or CRLF"));
        }
        if let Content::Rope(rope) = &self.content {
            return Ok(rope.char_to_utf16_cu(rope.byte_to_char(position as usize)) as u64);
        }
        if let Content::Large(large) = &self.content
            && large.original_index().is_some()
        {
            large.source.validate()?;
            return large.byte_to_utf16_indexed(position);
        }
        let mut total = 0;
        let mut offset = 0;
        while offset < position {
            let end = self.content.aligned_floor((offset + BLOCK).min(position))?;
            total += self.read(offset..end)?.encode_utf16().count() as u64;
            offset = end;
        }
        Ok(total)
    }

    pub fn utf16_to_byte(&self, units: u64) -> io::Result<u64> {
        if let Content::Rope(rope) = &self.content {
            if units > rope.len_utf16_cu() as u64 {
                return Err(invalid("UTF-16 position out of bounds"));
            }
            let character = rope.utf16_cu_to_char(units as usize);
            if rope.char_to_utf16_cu(character) as u64 != units {
                return Err(invalid("UTF-16 position splits a surrogate pair"));
            }
            let byte = rope.char_to_byte(character) as u64;
            if !self.content.edit_boundary(byte)? {
                return Err(invalid("UTF-16 position splits CRLF"));
            }
            return Ok(byte);
        }
        if let Content::Large(large) = &self.content
            && large.original_index().is_some()
        {
            large.source.validate()?;
            let byte = large.utf16_to_byte_indexed(units)?;
            if !self.content.edit_boundary(byte)? {
                return Err(invalid("UTF-16 position splits CRLF"));
            }
            return Ok(byte);
        }
        let mut total = 0;
        let mut offset = 0;
        loop {
            if total == units {
                if self.content.edit_boundary(offset)? {
                    return Ok(offset);
                }
                return Err(invalid("UTF-16 position splits CRLF"));
            }
            if offset == self.len() {
                break;
            }
            let end = self
                .content
                .aligned_floor((offset + BLOCK).min(self.len()))?;
            let text = self.read(offset..end)?;
            for ch in text.chars() {
                if total == units {
                    break;
                }
                total += ch.len_utf16() as u64;
                offset += ch.len_utf8() as u64;
                if total > units {
                    return Err(invalid("UTF-16 position splits a surrogate pair"));
                }
            }
        }
        Err(invalid("UTF-16 position out of bounds"))
    }

    fn grapheme_boundary(&self, position: u64, forward: bool) -> io::Result<u64> {
        if !self.content.edit_boundary(position)? {
            return Err(invalid("position splits a character or CRLF"));
        }
        let len = usize::try_from(self.len()).map_err(|_| invalid("text exceeds address space"))?;
        let mut cursor = GraphemeCursor::new(position as usize, len, true);
        let mut start = if forward {
            position
        } else {
            position.saturating_sub(BLOCK)
        };
        let mut end = if forward {
            (position + BLOCK).min(self.len())
        } else {
            position
        };
        loop {
            start = self.content.aligned_floor(start)?;
            end = self.content.aligned_floor(end)?;
            let chunk = self.read(start..end)?;
            let result = if forward {
                cursor.next_boundary(&chunk, start as usize)
            } else {
                cursor.prev_boundary(&chunk, start as usize)
            };
            match result {
                Ok(boundary) => return Ok(boundary.map_or(position, |offset| offset as u64)),
                Err(GraphemeIncomplete::NextChunk) => {
                    start = end;
                    end = (start + BLOCK).min(self.len());
                }
                Err(GraphemeIncomplete::PrevChunk) => {
                    end = start;
                    start = end.saturating_sub(BLOCK);
                }
                Err(GraphemeIncomplete::PreContext(context_end)) => {
                    let context_end = context_end as u64;
                    let context_start = self
                        .content
                        .aligned_floor(context_end.saturating_sub(BLOCK))?;
                    let context = self.read(context_start..context_end)?;
                    cursor.provide_context(&context, context_start as usize);
                }
                Err(GraphemeIncomplete::InvalidOffset) => {
                    return Err(invalid("grapheme cursor offset out of bounds"));
                }
            }
        }
    }

    pub fn previous_grapheme(&self, position: u64) -> io::Result<u64> {
        self.grapheme_boundary(position, false)
    }

    pub fn next_grapheme(&self, position: u64) -> io::Result<u64> {
        self.grapheme_boundary(position, true)
    }

    pub fn index(&self, cancel: &AtomicBool) -> io::Result<LineIndex> {
        self.index_with_progress(cancel, &AtomicU64::new(0))
    }

    pub fn index_with_progress(
        &self,
        cancel: &AtomicBool,
        indexed: &AtomicU64,
    ) -> io::Result<LineIndex> {
        indexed.store(0, Ordering::Release);
        check_cancel(cancel)?;
        let mut index = LineIndex {
            version: self.version,
            content_id: self.id,
            bytes: self.len(),
            lines: 1,
            stride: 1,
            offsets: Arc::new(vec![0]),
        };
        // Build sparse UTF-16 checkpoints in this same scan, but only for the
        // pristine original generation and only until they are installed once.
        let build_utf16 = match &self.content {
            Content::Large(large) => large.is_pristine() && large.original_index.get().is_none(),
            _ => false,
        };
        let mut points: Vec<(u64, u64)> = vec![(0, 0)];
        let mut units = 0u64;
        let mut stride = 1u64;
        let mut blocks = 0u64;
        let mut pending_cr = false;
        self.visit_chunks(|start, chunk| {
            check_cancel(cancel)?;
            for (i, byte) in chunk.bytes().enumerate() {
                let pos = start + i as u64;
                if pending_cr && byte != b'\n' {
                    index.push_line(pos);
                }
                if byte == b'\n' {
                    index.push_line(pos + 1);
                }
                pending_cr = byte == b'\r';
            }
            if build_utf16 {
                let limit = (UTF16_INDEX_BUDGET / size_of::<(u64, u64)>()).next_power_of_two() / 2;
                let mut local = 0usize;
                while local < chunk.len() {
                    let mut next = (local + UTF16_CHECKPOINT_STRIDE).min(chunk.len());
                    while next < chunk.len() && !chunk.is_char_boundary(next) {
                        next -= 1;
                    }
                    if next == local {
                        next = chunk.len();
                    }
                    let slice = &chunk[local..next];
                    units += slice.chars().map(|ch| ch.len_utf16() as u64).sum::<u64>();
                    if blocks.is_multiple_of(stride) {
                        points.push((start + next as u64, units));
                    }
                    blocks += 1;
                    if points.len() >= limit {
                        points = points.iter().step_by(2).copied().collect();
                        stride *= 2;
                    }
                    local = next;
                }
            }
            indexed.store(start + chunk.len() as u64, Ordering::Release);
            Ok(())
        })?;
        if pending_cr {
            index.push_line(self.len());
        }
        check_cancel(cancel)?;
        if build_utf16 && let Content::Large(large) = &self.content {
            let terminal = (self.len(), units);
            if points.last() != Some(&terminal) {
                points.push(terminal);
            }
            large.install_original_index(Utf16Index {
                bytes: self.len(),
                units,
                points,
            })?;
        }
        Ok(index)
    }
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "index canceled"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct LineIndex {
    version: u64,
    content_id: u64,
    bytes: u64,
    lines: u64,
    stride: u64,
    offsets: Arc<Vec<u64>>,
}

impl LineIndex {
    fn push_line(&mut self, start: u64) {
        if self.lines.is_multiple_of(self.stride) {
            Arc::make_mut(&mut self.offsets).push(start);
        }
        self.lines += 1;
        // Use a power-of-two limit so vector capacity growth stays within budget.
        let limit = (INDEX_BUDGET / size_of::<u64>()).next_power_of_two() / 2;
        if self.offsets.len() >= limit {
            self.offsets = Arc::new(self.offsets.iter().step_by(2).copied().collect());
            self.stride *= 2;
        }
    }

    pub fn line_count(&self) -> u64 {
        self.lines
    }

    pub fn indexed_bytes(&self) -> u64 {
        self.bytes
    }

    pub fn memory_bytes(&self) -> usize {
        self.offsets.capacity() * size_of::<u64>()
    }

    pub fn line_start(&self, snapshot: &Snapshot, line: u64) -> io::Result<u64> {
        if snapshot.id != self.content_id || snapshot.version != self.version || line >= self.lines
        {
            return Err(invalid("stale index or line out of bounds"));
        }
        snapshot.content.validate()?;
        let mut current_line = line / self.stride * self.stride;
        let mut position = self.offsets[(line / self.stride) as usize];
        if current_line == line {
            return Ok(position);
        }
        let mut pending_cr = false;
        while position < self.bytes {
            let end = (position + BLOCK).min(self.bytes);
            let bytes = snapshot.content.read_bytes(position..end)?;
            for (offset, byte) in bytes.into_iter().enumerate() {
                let pos = position + offset as u64;
                if pending_cr && byte != b'\n' {
                    current_line += 1;
                    if current_line == line {
                        return Ok(pos);
                    }
                }
                if byte == b'\n' {
                    current_line += 1;
                    if current_line == line {
                        return Ok(pos + 1);
                    }
                }
                pending_cr = byte == b'\r';
            }
            position = end;
        }
        if pending_cr && current_line + 1 == line {
            return Ok(self.bytes);
        }
        Err(invalid("line out of bounds"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<u64>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affinity {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionMap {
    segments: Vec<(Range<u64>, Range<u64>)>,
}

impl PositionMap {
    fn from_edits(edits: &[Edit]) -> Self {
        let mut previous_end = 0;
        let mut new_end = 0;
        let mut segments = Vec::with_capacity(edits.len());
        for edit in edits {
            let new_start = new_end + edit.range.start - previous_end;
            new_end = new_start + edit.text.len() as u64;
            previous_end = edit.range.end;
            segments.push((edit.range.clone(), new_start..new_end));
        }
        Self { segments }
    }

    fn inverse(&self) -> Self {
        Self {
            segments: self
                .segments
                .iter()
                .map(|(old, new)| (new.clone(), old.clone()))
                .collect(),
        }
    }

    pub fn map(&self, position: u64, affinity: Affinity) -> u64 {
        let mut old_end = 0;
        let mut new_end = 0;
        for (old, new) in &self.segments {
            if position < old.start {
                break;
            }
            if position == old.start || position < old.end {
                if old.is_empty() && affinity == Affinity::Right {
                    old_end = old.end;
                    new_end = new.end;
                    continue;
                }
                return match affinity {
                    Affinity::Left => new.start,
                    Affinity::Right => new.end,
                };
            }
            old_end = old.end;
            new_end = new.end;
        }
        new_end + position - old_end
    }

    /// Returns the bounding `(old_range, new_range)` spanned by all edits in this map.
    pub fn changed_ranges(&self) -> Option<(Range<u64>, Range<u64>)> {
        let first = self.segments.first()?;
        let last = self.segments.last()?;
        Some((first.0.start..last.0.end, first.1.start..last.1.end))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub version: u64,
    pub content_id: u64,
    pub map: PositionMap,
}

impl Change {
    pub fn changed_ranges(&self) -> Option<(Range<u64>, Range<u64>)> {
        self.map.changed_ranges()
    }
}

/// Pure edit plan produced by structural/format commands and applied atomically
/// as an isolated undo step via [`Document::apply_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPlan {
    pub base_version: u64,
    pub edits: Vec<Edit>,
    pub selection_after: Option<(BytePos, BytePos)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditGroup {
    Typing,
    Backspace,
    Delete,
}

fn merge_maps(
    previous: &PositionMap,
    current: &PositionMap,
    group: EditGroup,
) -> Option<PositionMap> {
    let [(old, middle)] = previous.segments.as_slice() else {
        return None;
    };
    let [(next, new)] = current.segments.as_slice() else {
        return None;
    };
    let segment = match group {
        EditGroup::Typing if old.is_empty() && next.is_empty() && middle.end == next.start => {
            (old.clone(), middle.start..new.end)
        }
        EditGroup::Backspace if middle.is_empty() && new.is_empty() && next.end == middle.start => {
            (next.start..old.end, new.clone())
        }
        EditGroup::Delete if middle.is_empty() && new.is_empty() && next.start == middle.start => {
            (old.start..old.end + next.end - next.start, new.clone())
        }
        _ => return None,
    };
    Some(PositionMap {
        segments: vec![segment],
    })
}

struct History {
    before: Snapshot,
    after: Snapshot,
    map: PositionMap,
    cost: u64,
    group: Option<(EditGroup, Instant)>,
}

pub struct Document {
    current: Snapshot,
    saved: u64,
    undo: VecDeque<History>,
    redo: Vec<History>,
    history_bytes: u64,
    writable: bool,
    index: Option<LineIndex>,
}

impl Document {
    fn with_content(content: Content, writable: bool) -> Self {
        let id = content_id();
        Self {
            current: Snapshot {
                content,
                version: 0,
                id,
            },
            saved: id,
            undo: VecDeque::new(),
            redo: Vec::new(),
            history_bytes: 0,
            writable,
            index: None,
        }
    }

    /// A non-editable view of the same immutable text generation.
    pub fn read_only_view(snapshot: Snapshot) -> Self {
        let saved = snapshot.content_id();
        Self {
            current: snapshot,
            saved,
            undo: VecDeque::new(),
            redo: Vec::new(),
            history_bytes: 0,
            writable: false,
            index: None,
        }
    }
    pub fn new(text: &str) -> Self {
        Self::with_content(Content::Rope(Rope::from_str(text)), true)
    }

    pub fn from_large(source: Arc<dyn RangeSource>) -> io::Result<Self> {
        Ok(Self::with_content(
            Content::Large(Box::new(LargeText::new(source)?)),
            false,
        ))
    }

    pub fn len(&self) -> u64 {
        self.current.len()
    }
    pub fn is_empty(&self) -> bool {
        self.current.is_empty()
    }
    pub fn version(&self) -> u64 {
        self.current.version
    }
    pub fn content_id(&self) -> u64 {
        self.current.id
    }
    pub fn is_large(&self) -> bool {
        self.current.is_large()
    }
    pub fn is_writable(&self) -> bool {
        self.writable
    }
    pub fn is_dirty(&self) -> bool {
        self.current.id != self.saved
    }
    pub fn mark_saved(&mut self, id: u64) {
        self.saved = id;
        self.break_undo_group();
    }
    pub fn break_undo_group(&mut self) {
        if let Some(entry) = self.undo.back_mut() {
            entry.group = None;
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.current.clone()
    }
    pub fn read(&self, range: Range<u64>) -> io::Result<String> {
        self.current.read(range)
    }
    pub fn prefix(&self, max_bytes: u64) -> io::Result<String> {
        self.current.prefix(max_bytes)
    }
    pub fn read_window(&self, range: Range<u64>) -> io::Result<(Range<u64>, String)> {
        self.current.read_window(range)
    }
    pub fn byte_to_utf16(&self, position: u64) -> io::Result<u64> {
        self.current.byte_to_utf16(position)
    }
    pub fn utf16_to_byte(&self, units: u64) -> io::Result<u64> {
        self.current.utf16_to_byte(units)
    }
    pub fn previous_grapheme(&self, position: u64) -> io::Result<u64> {
        self.current.previous_grapheme(position)
    }
    pub fn next_grapheme(&self, position: u64) -> io::Result<u64> {
        self.current.next_grapheme(position)
    }
    pub fn index(&self, cancel: &AtomicBool) -> io::Result<LineIndex> {
        self.current.index(cancel)
    }
    pub fn line_index(&self) -> Option<&LineIndex> {
        self.index.as_ref()
    }
    pub fn accept_index(&mut self, index: &LineIndex) -> io::Result<()> {
        if index.version != self.version() || index.content_id != self.content_id() {
            return Err(invalid("stale line index"));
        }
        self.current.content.validate()?;
        self.writable = true;
        self.index = Some(index.clone());
        Ok(())
    }

    pub fn replace(&mut self, range: Range<u64>, text: &str) -> io::Result<Change> {
        self.transact(
            self.version(),
            vec![Edit {
                range,
                text: text.into(),
            }],
        )
    }

    /// Coalesce consecutive key-driven edits. Other replacements retain their individual history.
    pub fn replace_grouped(
        &mut self,
        range: Range<u64>,
        text: &str,
        group: EditGroup,
    ) -> io::Result<Change> {
        let before = self.content_id();
        let change = self.replace(range, text)?;
        if change.content_id == before {
            return Ok(change);
        }
        let Some(mut current) = self.undo.pop_back() else {
            return Ok(change);
        };
        let now = Instant::now();
        current.group = Some((group, now));
        if current.after.content_id() != change.content_id {
            self.undo.push_back(current);
            return Ok(change);
        }
        if let Some(previous) = self.undo.back_mut()
            && previous.after.id == before
            && self.saved != before
            && previous.group.is_some_and(|(kind, instant)| {
                kind == group && now.duration_since(instant) <= Duration::from_millis(750)
            })
            && let Some(merged) = merge_maps(&previous.map, &current.map, group)
        {
            previous.after = current.after;
            previous.map = merged;
            previous.cost += current.cost;
            previous.group = current.group;
            return Ok(change);
        }
        self.undo.push_back(current);
        Ok(change)
    }

    pub fn transact(&mut self, base: u64, mut edits: Vec<Edit>) -> io::Result<Change> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "large text requires index validation",
            ));
        }
        if base != self.version() {
            return Err(invalid("stale transaction version"));
        }
        self.current.content.validate()?;
        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for (i, edit) in edits.iter().enumerate() {
            if edit.range.start > edit.range.end
                || !self.current.content.edit_boundary(edit.range.start)?
                || !self.current.content.edit_boundary(edit.range.end)?
            {
                return Err(invalid("invalid edit range"));
            }
            if i > 0 {
                let previous = &edits[i - 1].range;
                if previous.end > edit.range.start || previous.start == edit.range.start {
                    return Err(invalid("overlapping edit ranges"));
                }
            }
        }
        edits.retain(|edit| !edit.range.is_empty() || !edit.text.is_empty());
        let map = PositionMap::from_edits(&edits);
        if edits.is_empty() {
            return Ok(self.change(map));
        }
        let mut cost = edits
            .iter()
            .map(|edit| edit.range.end - edit.range.start + edit.text.len() as u64)
            .sum::<u64>();
        let before = self.snapshot();
        let mut after = before.clone();
        for edit in edits.into_iter().rev() {
            after.content.replace(edit.range, &edit.text)?;
        }
        if let Content::Large(large) = &after.content {
            cost = cost.saturating_add((large.pieces.len() * size_of::<Piece>()) as u64);
        }
        after.content.validate()?;
        after.version += 1;
        after.id = content_id();
        let change = Change {
            version: after.version,
            content_id: after.id,
            map: map.clone(),
        };
        self.history_bytes -= self.redo.iter().map(|entry| entry.cost).sum::<u64>();
        self.redo.clear();
        if cost <= HISTORY_BUDGET {
            self.history_bytes += cost;
            self.undo.push_back(History {
                before,
                after: after.clone(),
                map,
                cost,
                group: None,
            });
            while self.history_bytes > HISTORY_BUDGET {
                if let Some(entry) = self.undo.pop_front() {
                    self.history_bytes -= entry.cost;
                }
            }
        } else {
            // Over-budget single transaction: evict older history but retain this
            // single complete snapshot so the edit remains undoable.
            self.undo.clear();
            self.history_bytes = cost;
            self.undo.push_back(History {
                before,
                after: after.clone(),
                map,
                cost,
                group: None,
            });
        }
        self.current = after;
        self.index = None;
        Ok(change)
    }

    /// Applies an [`EditPlan`] atomically as a standalone undo step (never
    /// merged with prior typing). Validates `selection_after` against the new
    /// document length if provided.
    pub fn apply_plan(
        &mut self,
        plan: EditPlan,
    ) -> io::Result<(Change, Option<(BytePos, BytePos)>)> {
        self.break_undo_group();
        let change = self.transact(plan.base_version, plan.edits)?;
        let len = self.len();
        let selection = plan
            .selection_after
            .map(|(a, b)| (BytePos(a.0.min(len)), BytePos(b.0.min(len))));
        Ok((change, selection))
    }

    fn change(&self, map: PositionMap) -> Change {
        Change {
            version: self.version(),
            content_id: self.content_id(),
            map,
        }
    }

    pub fn undo(&mut self) -> io::Result<Option<Change>> {
        self.current.content.validate()?;
        let Some(entry) = self.undo.back() else {
            return Ok(None);
        };
        entry.before.content.validate()?;
        let mut entry = self.undo.pop_back().unwrap();
        entry.group = None;
        self.break_undo_group();
        let version = self.version() + 1;
        self.current = entry.before.clone();
        self.index = None;
        self.current.version = version;
        let change = self.change(entry.map.inverse());
        self.redo.push(entry);
        Ok(Some(change))
    }

    pub fn redo(&mut self) -> io::Result<Option<Change>> {
        self.current.content.validate()?;
        let Some(entry) = self.redo.last() else {
            return Ok(None);
        };
        entry.after.content.validate()?;
        let mut entry = self.redo.pop().unwrap();
        entry.group = None;
        let version = self.version() + 1;
        self.current = entry.after.clone();
        self.index = None;
        self.current.version = version;
        let change = self.change(entry.map.clone());
        self.undo.push_back(entry);
        Ok(Some(change))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use unicode_segmentation::UnicodeSegmentation;

    struct BytesSource {
        bytes: Vec<u8>,
        changed: AtomicBool,
    }

    impl RangeSource for BytesSource {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
            let data = &self.bytes[offset as usize..];
            let count = data.len().min(buffer.len()).min(4096);
            buffer[..count].copy_from_slice(&data[..count]);
            Ok(count)
        }
        fn validate(&self) -> io::Result<()> {
            if self.changed.load(Ordering::Acquire) {
                Err(io::Error::other("changed original"))
            } else {
                Ok(())
            }
        }
    }

    fn indexed_large(text: &str) -> (Document, Arc<BytesSource>) {
        let source = Arc::new(BytesSource {
            bytes: text.as_bytes().to_owned(),
            changed: AtomicBool::new(false),
        });
        let mut doc = Document::from_large(source.clone()).unwrap();
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        doc.accept_index(&index).unwrap();
        (doc, source)
    }

    #[test]
    fn snapshot_view_follows_a_single_immutable_generation() {
        let mut source = Document::new("中文 Markdown");
        let snapshot = source.snapshot();
        let mut preview = Document::read_only_view(snapshot.clone());
        assert_eq!(preview.content_id(), source.content_id());
        assert_eq!(preview.version(), source.version());
        assert!(preview.replace(0..0, "非法编辑").is_err());
        source.replace(0..6, "English").unwrap();
        assert_eq!(preview.read(0..preview.len()).unwrap(), "中文 Markdown");
        let latest = Document::read_only_view(source.snapshot());
        assert_eq!(latest.read(0..latest.len()).unwrap(), "English Markdown");
        assert!(!latest.is_dirty());
    }

    #[test]
    fn utf16_graphemes_crlf_and_validation() {
        let text = "A中e\u{301}👩🏽‍💻🇺🇳🇨🇳\r\n末";
        for doc in [Document::new(text), indexed_large(text).0] {
            let boundaries: Vec<_> = text
                .grapheme_indices(true)
                .map(|(i, _)| i as u64)
                .chain(std::iter::once(text.len() as u64))
                .collect();
            for pair in boundaries.windows(2) {
                assert_eq!(doc.next_grapheme(pair[0]).unwrap(), pair[1]);
                assert_eq!(doc.previous_grapheme(pair[1]).unwrap(), pair[0]);
                let units = doc.byte_to_utf16(pair[0]).unwrap();
                assert_eq!(doc.utf16_to_byte(units).unwrap(), pair[0]);
            }
            assert_eq!(doc.previous_grapheme(0).unwrap(), 0);
            assert_eq!(doc.next_grapheme(doc.len()).unwrap(), doc.len());
            assert!(doc.byte_to_utf16(2).is_err());
            assert!(doc.byte_to_utf16(text.find('\n').unwrap() as u64).is_err());
            let emoji = text.find('👩').unwrap() as u64;
            assert!(
                doc.utf16_to_byte(doc.byte_to_utf16(emoji).unwrap() + 1)
                    .is_err()
            );
        }
    }

    #[test]
    fn transaction_mapping_undo_and_save_identity() {
        for mut doc in [Document::new("0123456789"), indexed_large("0123456789").0] {
            let changes = vec![
                Edit {
                    range: 1..3,
                    text: "a".into(),
                },
                Edit {
                    range: 6..6,
                    text: "XY".into(),
                },
            ];
            let change = doc.transact(0, changes).unwrap();
            assert_eq!(doc.prefix(100).unwrap(), "0a345XY6789");
            assert_eq!(change.map.map(2, Affinity::Left), 1);
            assert_eq!(change.map.map(2, Affinity::Right), 2);
            assert_eq!(change.map.map(6, Affinity::Left), 5);
            assert_eq!(change.map.map(6, Affinity::Right), 7);
            assert!(doc.transact(0, vec![]).is_err());
            let frozen = doc.snapshot();
            doc.replace(0..1, "Z").unwrap();
            doc.mark_saved(frozen.content_id());
            assert!(doc.is_dirty());
            doc.undo().unwrap();
            assert!(!doc.is_dirty());
            assert_eq!(doc.version(), 3);
            doc.redo().unwrap();
            assert!(doc.is_dirty());
            assert_eq!(doc.version(), 4);
            let mut bytes = Vec::new();
            frozen.write_to(&mut bytes).unwrap();
            assert_eq!(bytes, b"0a345XY6789");
            assert!(
                doc.transact(
                    4,
                    vec![
                        Edit {
                            range: 0..2,
                            text: "".into()
                        },
                        Edit {
                            range: 1..2,
                            text: "".into()
                        },
                    ]
                )
                .is_err()
            );
            assert_eq!(doc.version(), 4);
        }
    }

    #[test]
    fn large_index_cancel_external_change_and_split_character() {
        let mut text = "x".repeat(BLOCK as usize - 1);
        text.push_str("中\r\nlast\rfinish\n");
        let source = Arc::new(BytesSource {
            bytes: text.as_bytes().to_vec(),
            changed: AtomicBool::new(false),
        });
        let mut doc = Document::from_large(source.clone()).unwrap();
        assert_eq!(doc.prefix(BLOCK).unwrap().len(), BLOCK as usize - 1);
        assert!(doc.replace(0..0, "a").is_err());
        assert_eq!(
            doc.index(&AtomicBool::new(true)).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        assert_eq!(index.line_count(), 4);
        let starts = [0, BLOCK + 4, BLOCK + 9, doc.len()];
        for (i, start) in starts.iter().enumerate() {
            assert_eq!(index.line_start(&doc.snapshot(), i as u64).unwrap(), *start);
        }
        doc.accept_index(&index).unwrap();
        doc.replace(BLOCK - 1..BLOCK + 2, "猫").unwrap();
        assert_eq!(doc.read(BLOCK - 1..BLOCK + 2).unwrap(), "猫");
        assert!(index.line_start(&doc.snapshot(), 0).is_err());
        source.changed.store(true, Ordering::Release);
        assert!(doc.read(0..10).is_err());
        assert!(doc.replace(0..0, "b").is_err());
        assert!(doc.undo().is_err());
    }

    #[test]
    fn long_cluster_across_chunk_boundaries() {
        let mut text = "a".repeat(BLOCK as usize - 4);
        let start = text.len() as u64;
        text.push('e');
        for _ in 0..(BLOCK / 2 + 20) {
            text.push('\u{301}');
        }
        let end = text.len() as u64;
        text.push('x');
        let (doc, _) = indexed_large(&text);
        assert_eq!(doc.next_grapheme(start).unwrap(), end);
        assert_eq!(doc.previous_grapheme(end).unwrap(), start);
    }

    #[test]
    fn damaged_utf8_cannot_enable_writes() {
        let source = Arc::new(BytesSource {
            bytes: vec![b'a', 0xff],
            changed: AtomicBool::new(false),
        });
        let doc = Document::from_large(source).unwrap();
        assert!(doc.index(&AtomicBool::new(false)).is_err());
        assert!(!doc.is_writable());
    }

    #[test]
    fn grouped_typing_and_deletion_respect_save_boundaries() {
        let mut doc = Document::new("a");
        doc.replace_grouped(1..1, "中", EditGroup::Typing).unwrap();
        doc.replace_grouped(4..4, "文", EditGroup::Typing).unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "a中文");
        doc.mark_saved(doc.content_id());
        doc.replace_grouped(7..7, "!", EditGroup::Typing).unwrap();
        doc.undo().unwrap();
        assert!(!doc.is_dirty());
        doc.undo().unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "a");
        doc.redo().unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "a中文");
        doc.replace_grouped(4..7, "", EditGroup::Backspace).unwrap();
        doc.replace_grouped(1..4, "", EditGroup::Backspace).unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "a");
        doc.undo().unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "a中文");
        doc.replace_grouped(1..4, "", EditGroup::Delete).unwrap();
        doc.replace_grouped(1..4, "", EditGroup::Delete).unwrap();
        doc.undo().unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "a中文");
    }

    #[test]
    fn sparse_index_lookup_and_budget() {
        let text = "line\r\n".repeat(2_100_000);
        let (doc, _) = indexed_large(&text);
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        assert_eq!(index.line_count(), 2_100_001);
        assert!(index.memory_bytes() <= INDEX_BUDGET);
        let snapshot = doc.snapshot();
        for line in [0, 1, 2, 101, 2_097_151, 2_097_152, 2_100_000] {
            assert_eq!(index.line_start(&snapshot, line).unwrap(), line * 6);
        }
    }

    #[test]
    #[ignore = "manual physical 1 GiB file and index performance probe"]
    fn physical_gib_probe() {
        use std::fs::{File, OpenOptions};
        use std::io::{Read, Seek, SeekFrom};
        use std::sync::Mutex;

        struct TempFile(std::path::PathBuf);
        impl Drop for TempFile {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        struct Disk {
            file: Mutex<File>,
            len: u64,
            modified: std::time::SystemTime,
        }
        impl RangeSource for Disk {
            fn len(&self) -> u64 {
                self.len
            }
            fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
                let mut file = self.file.lock().unwrap();
                file.seek(SeekFrom::Start(offset))?;
                file.read(buffer)
            }
            fn validate(&self) -> io::Result<()> {
                let meta = self.file.lock().unwrap().metadata()?;
                if meta.len() != self.len || meta.modified()? != self.modified {
                    return Err(io::Error::other("original changed"));
                }
                Ok(())
            }
        }
        let path =
            std::env::temp_dir().join(format!("papyrus-core-probe-{}.tmp", std::process::id()));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .read(true)
            .open(&path)
            .unwrap();
        let _cleanup = TempFile(path);
        let size = 1024 * 1024 * 1024u64;
        file.set_len(size).unwrap();
        file.sync_all().unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        let source = Arc::new(Disk {
            file: Mutex::new(file),
            len: size,
            modified,
        });
        let start = Instant::now();
        let doc = Document::from_large(source).unwrap();
        let prefix = doc.prefix(64 * 1024).unwrap();
        let first = start.elapsed();
        assert_eq!(prefix.len(), 64 * 1024);
        let start = Instant::now();
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        let indexed = start.elapsed();
        assert_eq!(index.indexed_bytes(), size);
        assert_eq!(index.line_count(), 1);
        println!(
            "physical 1 GiB (zero-filled long line), 64 KiB prefix: {first:?}; index: {indexed:?}; index capacity: {} bytes; pid {}",
            index.memory_bytes(),
            std::process::id()
        );
        #[cfg(windows)]
        {
            let command = format!(
                "(Get-Process -Id {}) | Select-Object WorkingSet64,PeakWorkingSet64 | ConvertTo-Json -Compress",
                std::process::id()
            );
            let report = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-Command", &command])
                .output()
                .unwrap();
            println!(
                "process memory: {}",
                String::from_utf8_lossy(&report.stdout)
            );
        }
    }

    struct CountingSource {
        bytes: Vec<u8>,
        reads: AtomicU64,
    }

    impl CountingSource {
        fn new(text: &str) -> Arc<Self> {
            Arc::new(Self {
                bytes: text.as_bytes().to_owned(),
                reads: AtomicU64::new(0),
            })
        }
        fn reset(&self) {
            self.reads.store(0, Ordering::Release);
        }
        fn read_bytes(&self) -> u64 {
            self.reads.load(Ordering::Acquire)
        }
    }

    impl RangeSource for CountingSource {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
            let data = &self.bytes[offset as usize..];
            let count = data.len().min(buffer.len()).min(4096);
            buffer[..count].copy_from_slice(&data[..count]);
            self.reads.fetch_add(count as u64, Ordering::Relaxed);
            Ok(count)
        }
    }

    fn counting_indexed(text: &str) -> (Document, Arc<CountingSource>) {
        let source = CountingSource::new(text);
        let mut doc = Document::from_large(source.clone()).unwrap();
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        doc.accept_index(&index).unwrap();
        (doc, source)
    }

    fn ref_units(text: &str, byte: u64) -> u64 {
        text[..byte as usize].encode_utf16().count() as u64
    }

    fn char_boundary_near(text: &str, target: u64) -> u64 {
        let mut byte = target.min(text.len() as u64);
        while !text.is_char_boundary(byte as usize) {
            byte -= 1;
        }
        byte
    }

    const READ_BOUND: u64 = 2 * 1024 * 1024;

    fn check_deep(snap: &Snapshot, reference: &str, source: &CountingSource) {
        let byte = char_boundary_near(reference, reference.len() as u64 * 9 / 10);
        let units = ref_units(reference, byte);
        source.reset();
        assert_eq!(snap.byte_to_utf16(byte).unwrap(), units);
        assert_eq!(snap.utf16_to_byte(units).unwrap(), byte);
        let reads = source.read_bytes();
        assert!(
            reads < READ_BOUND,
            "deep query read {reads} bytes (bound {READ_BOUND})"
        );
    }

    #[test]
    fn utf16_checkpoints_mixed_crlf_deep_and_cross_block() {
        // "x中😀\r\n" = 10 bytes, 6 UTF-16 units per repetition.
        let unit = "x中😀\r\n";
        let reps = 60_000usize; // 600_000 bytes, spans multiple 256 KiB blocks
        let text = unit.repeat(reps);
        let (doc, _source) = counting_indexed(&text);
        let len = text.len() as u64;
        assert_eq!(doc.len(), len);
        for rep in [0usize, 1, 2, 25_000, 26_214, 26_215, 59_999] {
            let base = rep as u64 * 10;
            let ubase = rep as u64 * 6;
            assert_eq!(doc.byte_to_utf16(base).unwrap(), ubase);
            assert_eq!(doc.utf16_to_byte(ubase).unwrap(), base);
            assert_eq!(doc.byte_to_utf16(base + 1).unwrap(), ubase + 1); // 中
            assert_eq!(doc.utf16_to_byte(ubase + 1).unwrap(), base + 1);
            assert_eq!(doc.byte_to_utf16(base + 4).unwrap(), ubase + 2); // 😀
            assert_eq!(doc.utf16_to_byte(ubase + 2).unwrap(), base + 4);
            assert_eq!(doc.byte_to_utf16(base + 8).unwrap(), ubase + 4); // \r
            assert_eq!(doc.utf16_to_byte(ubase + 4).unwrap(), base + 8);
            // \n start splits CRLF; both directions must fail.
            assert!(doc.byte_to_utf16(base + 9).is_err());
            assert!(doc.utf16_to_byte(ubase + 5).is_err());
            // Half of the 😀 surrogate pair must fail.
            assert!(doc.utf16_to_byte(ubase + 3).is_err());
            assert_eq!(doc.byte_to_utf16(base).unwrap(), ref_units(&text, base));
        }
        assert_eq!(doc.byte_to_utf16(len).unwrap(), reps as u64 * 6);
        assert_eq!(doc.utf16_to_byte(reps as u64 * 6).unwrap(), len);
        assert!(doc.utf16_to_byte(reps as u64 * 6 + 1).is_err());
        assert!(doc.byte_to_utf16(len + 1).is_err());
    }

    #[test]
    fn deep_queries_read_bounded_across_edits_undo_redo_and_freeze() {
        // "x中😀" = 8 bytes, 4 UTF-16 units, no CRLF: every char boundary is an edit boundary.
        let text = "x中😀".repeat(700_000); // 5_600_000 bytes (~5.3 MiB)
        let (mut doc, source) = counting_indexed(&text);
        let stage0 = text.clone();
        check_deep(&doc.snapshot(), &stage0, &source);

        let frozen = doc.snapshot();
        check_deep(&frozen, &stage0, &source);

        // First edit: insert deep.
        let pos = char_boundary_near(&stage0, stage0.len() as u64 * 3 / 4);
        let stage1 = format!(
            "{}插入😀{}",
            &stage0[..pos as usize],
            &stage0[pos as usize..]
        );
        doc.replace(pos..pos, "插入😀").unwrap();
        assert_eq!(doc.len(), stage1.len() as u64);
        check_deep(&doc.snapshot(), &stage1, &source);

        // Subsequent edit: delete a deep range.
        let dstart = char_boundary_near(&stage1, stage1.len() as u64 * 4 / 5);
        let dend = char_boundary_near(&stage1, dstart + 8);
        let stage2 = format!("{}{}", &stage1[..dstart as usize], &stage1[dend as usize..]);
        doc.replace(dstart..dend, "").unwrap();
        assert_eq!(doc.len(), stage2.len() as u64);
        check_deep(&doc.snapshot(), &stage2, &source);

        // Undo -> stage1, then stage0.
        doc.undo().unwrap();
        check_deep(&doc.snapshot(), &stage1, &source);
        doc.undo().unwrap();
        check_deep(&doc.snapshot(), &stage0, &source);
        // Redo -> stage1, then stage2.
        doc.redo().unwrap();
        check_deep(&doc.snapshot(), &stage1, &source);
        doc.redo().unwrap();
        check_deep(&doc.snapshot(), &stage2, &source);

        // The frozen pre-edit snapshot still answers correctly and bounded.
        check_deep(&frozen, &stage0, &source);
    }

    #[test]
    fn reindex_preserves_original_checkpoints() {
        let text = "x中😀".repeat(300_000); // 2_400_000 bytes
        let (mut doc, source) = counting_indexed(&text);
        let deep = char_boundary_near(&text, text.len() as u64 * 4 / 5);
        let units = ref_units(&text, deep);

        doc.replace(deep..deep, "猫").unwrap();
        let edited = format!("{}猫{}", &text[..deep as usize], &text[deep as usize..]);
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        doc.accept_index(&index).unwrap();
        let epos = deep + "猫".len() as u64;
        let eunits = ref_units(&edited, epos);
        source.reset();
        assert_eq!(doc.byte_to_utf16(epos).unwrap(), eunits);
        assert_eq!(doc.utf16_to_byte(eunits).unwrap(), epos);
        assert!(source.read_bytes() < READ_BOUND);

        // Undo to the pristine original and re-index: original checkpoints survive.
        doc.undo().unwrap();
        let index2 = doc.index(&AtomicBool::new(false)).unwrap();
        doc.accept_index(&index2).unwrap();
        source.reset();
        assert_eq!(doc.byte_to_utf16(deep).unwrap(), units);
        assert_eq!(doc.utf16_to_byte(units).unwrap(), deep);
        assert!(source.read_bytes() < READ_BOUND);
    }

    #[test]
    fn utf16_checkpoint_budget_and_endpoints() {
        let text = "x中😀".repeat(300_000);
        let (doc, _) = counting_indexed(&text);
        let snap = doc.snapshot();
        let Content::Large(large) = &snap.content else {
            panic!("expected large content");
        };
        let index = large.original_index.get().expect("checkpoints installed");
        assert_eq!(index.bytes, text.len() as u64);
        assert_eq!(index.units, ref_units(&text, text.len() as u64));
        assert_eq!(index.points.first(), Some(&(0, 0)));
        assert_eq!(index.points.last(), Some(&(index.bytes, index.units)));
        assert!(index.points.capacity() * size_of::<(u64, u64)>() <= UTF16_INDEX_BUDGET);
        for pair in index.points.windows(2) {
            assert!(pair[0].0 < pair[1].0);
            assert!(pair[0].1 < pair[1].1);
            assert!(text.is_char_boundary(pair[1].0 as usize));
        }
    }

    #[test]
    fn unindexed_large_keeps_slow_path_correct() {
        let text = "x中😀\r\n".repeat(30_000); // 300_000 bytes
        let source = CountingSource::new(&text);
        let doc = Document::from_large(source.clone()).unwrap();
        let snap = doc.snapshot();
        let Content::Large(large) = &snap.content else {
            panic!("expected large content");
        };
        assert!(large.original_index.get().is_none());
        let deep = 25_000u64 * 10; // rep start, an edit boundary
        let units = ref_units(&text, deep);
        assert_eq!(doc.byte_to_utf16(deep).unwrap(), units);
        assert_eq!(doc.utf16_to_byte(units).unwrap(), deep);
        assert!(large.original_index.get().is_none());
    }

    #[test]
    fn edit_plan_is_isolated_single_undo_step_and_reports_changed_ranges() {
        let mut doc = Document::new("hello ");
        let c1 = doc
            .replace_grouped(6..6, "world", EditGroup::Typing)
            .unwrap();
        assert_eq!(c1.changed_ranges(), Some((6..6, 6..11)));

        let plan = EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: 6..11,
                text: "**world**".into(),
            }],
            selection_after: Some((BytePos(6), BytePos(15))),
        };
        let (c2, sel) = doc.apply_plan(plan).unwrap();
        assert_eq!(c2.changed_ranges(), Some((6..11, 6..15)));
        assert_eq!(sel, Some((BytePos(6), BytePos(15))));
        assert_eq!(doc.read(0..doc.len()).unwrap(), "hello **world**");

        // Single undo reverts only the EditPlan, not the prior typing group.
        doc.undo().unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "hello world");
        doc.undo().unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "hello ");
    }

    #[test]
    fn over_budget_transaction_remains_undoable() {
        let mut doc = Document::new("seed");
        // Directly construct a >64 MiB replacement only if cheap? Instead test
        // the exact boundary with a 65 MiB string in a single transaction.
        let big = "a".repeat((HISTORY_BUDGET + 1024) as usize);
        let _ = doc.replace(0..4, &big).unwrap();
        assert_eq!(doc.len(), big.len() as u64);
        assert!(doc.undo().unwrap().is_some());
        assert_eq!(doc.read(0..doc.len()).unwrap(), "seed");
    }
}
