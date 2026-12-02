use std::collections::BTreeSet;

pub const MAX_BOOKMARKS: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookmarkSet {
    lines: BTreeSet<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggled {
    Added,
    Removed,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditSpan {
    pub start_row: u32,
    pub start_column: u32,
    pub old_end_row: u32,
    pub old_end_column: u32,
    pub new_end_row: u32,
    pub new_end_column: u32,
}

impl EditSpan {
    fn inserts_at_line_start(&self) -> bool {
        self.start_column == 0
            && self.old_end_row == self.start_row
            && self.old_end_column == 0
            && self.new_end_column == 0
            && self.new_end_row > self.start_row
    }

    fn removes_whole_lines(&self) -> bool {
        self.start_column == 0
            && self.old_end_column == 0
            && self.old_end_row > self.start_row
            && self.new_end_row == self.start_row
            && self.new_end_column == 0
    }
}

impl BookmarkSet {
    pub fn restore(lines: &[u32], line_count: u32) -> Self {
        Self {
            lines: lines
                .iter()
                .copied()
                .filter(|line| *line < line_count)
                .take(MAX_BOOKMARKS)
                .collect(),
        }
    }

    pub fn to_lines(&self) -> Vec<u32> {
        self.lines.iter().copied().collect()
    }

    pub fn within(&self, rows: std::ops::Range<u32>) -> impl Iterator<Item = u32> + '_ {
        self.lines.range(rows).copied()
    }

    pub fn contains(&self, line: u32) -> bool {
        self.lines.contains(&line)
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }

    pub fn retain_below(&mut self, line_count: u32) {
        self.lines.retain(|line| *line < line_count);
    }

    pub fn toggle(&mut self, line: u32) -> Toggled {
        if self.lines.remove(&line) {
            return Toggled::Removed;
        }
        if self.lines.len() >= MAX_BOOKMARKS {
            return Toggled::Full;
        }
        self.lines.insert(line);
        Toggled::Added
    }

    pub fn step(&self, from: u32, forward: bool) -> Option<u32> {
        let found = if forward {
            self.lines
                .range(from.saturating_add(1)..)
                .next()
                .or_else(|| self.lines.iter().next())
        } else {
            self.lines
                .range(..from)
                .next_back()
                .or_else(|| self.lines.iter().next_back())
        };
        found.copied().filter(|line| *line != from)
    }

    pub fn apply_edit(&mut self, edit: EditSpan) {
        let (start, old_end, new_end) = (edit.start_row, edit.old_end_row, edit.new_end_row);
        self.lines = std::mem::take(&mut self.lines)
            .into_iter()
            .filter_map(|line| moved_line(line, &edit, (start, old_end, new_end)))
            .collect();
    }
}

fn moved_line(line: u32, edit: &EditSpan, (start, old_end, new_end): (u32, u32, u32)) -> Option<u32> {
    let shift = |by: i64| u32::try_from(i64::from(line) + by).ok();
    if edit.inserts_at_line_start() {
        return if line >= start {
            shift(i64::from(new_end - start))
        } else {
            Some(line)
        };
    }
    if edit.removes_whole_lines() {
        return match line {
            line if line < start => Some(line),
            line if line < old_end => None,
            _ => shift(-i64::from(old_end - start)),
        };
    }
    match line {
        line if line <= start => Some(line),
        line if line <= old_end => None,
        _ => shift(i64::from(new_end) - i64::from(old_end)),
    }
}

#[cfg(test)]
#[path = "editor_bookmarks_tests.rs"]
mod tests;
