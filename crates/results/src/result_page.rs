use std::num::NonZeroU64;
use std::ops::Range;

pub const DEFAULT_PAGE_ROWS: u64 = 5_000;
pub const PAGE_SIZES: [u64; 4] = [500, 1_000, 5_000, 20_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pager {
    total: u64,
    page: u64,
    rows: NonZeroU64,
    pub append: bool,
}

impl Pager {
    pub fn new(total: u64) -> Self {
        Pager {
            total,
            page: 0,
            rows: NonZeroU64::new(DEFAULT_PAGE_ROWS).unwrap_or(NonZeroU64::MIN),
            append: false,
        }
    }

    pub fn pages(&self) -> u64 {
        self.total.div_ceil(self.rows()).max(1)
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn page(&self) -> u64 {
        self.page
    }

    pub fn rows(&self) -> u64 {
        self.rows.get()
    }

    pub fn can_next(&self) -> bool {
        self.page < self.pages() - 1
    }

    pub fn can_previous(&self) -> bool {
        !self.append && self.page > 0
    }

    pub fn first(&mut self) {
        if !self.append {
            self.page = 0;
        }
    }

    pub fn last(&mut self) {
        self.page = self.pages() - 1;
    }

    pub fn next(&mut self) {
        if self.can_next() {
            self.page += 1;
        }
    }

    pub fn previous(&mut self) {
        if self.can_previous() {
            self.page -= 1;
        }
    }

    fn page_start(&self) -> u64 {
        self.page * self.rows()
    }

    pub fn window(&self) -> Range<u64> {
        let start = self.page_start();
        let end = start + (self.total - start).min(self.rows());
        (if self.append { 0 } else { start })..end
    }

    pub fn range(&self) -> (u64, u64) {
        let window = self.window();
        if window.is_empty() {
            (0, 0)
        } else {
            (window.start + 1, window.end)
        }
    }

    pub fn contains_row(&mut self, row: u64) {
        self.page = (row / self.rows()).min(self.pages() - 1);
    }

    pub fn with_total(self, total: u64) -> Self {
        Pager { total, page: 0, ..self }
    }

    pub fn with_received_total(self, total: u64) -> Self {
        let mut updated = Self { total, ..self };
        updated.page = updated.page.min(updated.pages() - 1);
        updated
    }

    pub fn resized(self, rows: u64) -> Self {
        let Some(rows) = NonZeroU64::new(rows) else {
            return self;
        };
        let mut resized = Pager { rows, ..self };
        resized.contains_row(self.page_start());
        resized
    }
}

#[derive(Debug, Default)]
pub struct MatchCursor {
    pub matches: Vec<u64>,
    pub current: Option<usize>,
}

impl MatchCursor {
    pub fn set(&mut self, matches: Vec<u64>) {
        self.matches = matches;
        self.current = None;
    }

    pub fn step(&mut self, forward: bool) -> Option<u64> {
        let count = self.matches.len();
        if count == 0 {
            return None;
        }
        let next = match (self.current, forward) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(index), true) => (index + 1) % count,
            (Some(index), false) => (index + count - 1) % count,
        };
        self.current = Some(next);
        self.matches.get(next).copied()
    }

    pub fn status(&self, capped: bool) -> String {
        let count = self.matches.len();
        if count == 0 {
            return "No match".into();
        }
        let shown = self.current.map_or(0, |index| index + 1);
        let more = if capped { "+" } else { "" };
        format!("Match {shown} of {count}{more}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_page_at_the_integer_limit_ends_at_the_result_total() {
        let mut pager = Pager::new(u64::MAX).resized(2);
        pager.last();
        assert_eq!(pager.window(), u64::MAX - 1..u64::MAX);
        assert_eq!(pager.range(), (u64::MAX, u64::MAX));
        pager.next();
        assert_eq!(pager.resized(1).window(), u64::MAX - 1..u64::MAX);
        pager.append = true;
        assert_eq!(pager.window(), 0..u64::MAX);
    }

    #[test]
    fn pages_partition_small_results_and_resize_keeps_the_anchor() {
        for total in 0..=64 {
            for size in 1..=16 {
                let mut pager = Pager::new(total).resized(size);
                let mut covered = 0;
                for page in 0..pager.pages() {
                    let window = pager.window();
                    assert_eq!(pager.page(), page);
                    assert_eq!(window, covered..(covered + size).min(total));
                    for row in window.clone() {
                        let mut located = pager;
                        located.contains_row(row);
                        assert_eq!(located.page(), page);
                    }
                    for next_size in 1..=16 {
                        let resized = pager.resized(next_size).window();
                        assert!(total == 0 || resized.contains(&window.start));
                    }
                    let mut appended = pager;
                    appended.append = true;
                    appended.previous();
                    assert_eq!(appended.window(), 0..window.end);
                    assert_eq!(pager.resized(0), pager);
                    covered = window.end;
                    pager.next();
                }
                assert_eq!(covered, total);
                assert_eq!(pager.page(), pager.pages() - 1);
            }
        }
    }
}

#[cfg(test)]
mod receiving_tests {
    use super::*;

    #[test]
    fn receiving_more_rows_preserves_the_current_page_in_both_pager_modes() {
        for append in [false, true] {
            let mut pager = Pager::new(12_000);
            pager.append = append;
            pager.next();
            let pager = pager.with_received_total(25_000);
            assert_eq!(pager.page(), 1);
            assert_eq!(pager.window(), if append { 0..10_000 } else { 5_000..10_000 });
            assert_eq!(pager.with_received_total(0).window(), 0..0);
        }
    }
}
