//! Map UTF-8 byte positions through atomic edits and grouped undo operations.
use super::*;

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
    pub(super) fn from_edits(edits: &[Edit]) -> Self {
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

    pub(super) fn inverse(&self) -> Self {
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

pub(super) fn merge_maps(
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
