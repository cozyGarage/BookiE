#[derive(Default)]
pub struct PageIndex {
    ends: Vec<usize>,
}

pub fn page_row_starts_from_counts(counts: &[usize]) -> Vec<usize> {
    let mut total = 0usize;
    counts
        .iter()
        .map(|count| {
            let start = total.saturating_add(1);
            total = total.saturating_add(*count);
            start
        })
        .collect()
}

impl PageIndex {
    pub fn new(counts: &[usize]) -> Self {
        let mut index = Self {
            ends: Vec::with_capacity(counts.len()),
        };
        for &count in counts {
            index.push_page(count);
        }
        index
    }

    pub(crate) fn push_page(&mut self, count: usize) {
        self.ends.push(self.len().saturating_add(count));
    }

    pub(crate) fn row_starts(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(0)
            .chain(self.ends.iter().copied())
            .take(self.ends.len())
            .map(|start| start.saturating_add(1))
    }

    pub fn row(&self, row: usize) -> Option<(u64, usize)> {
        let page = self.ends.partition_point(|end| *end <= row);
        let end = *self.ends.get(page)?;
        let start = page.checked_sub(1).map_or(0, |previous| self.ends[previous]);
        (row < end).then_some((page as u64, row - start))
    }

    pub fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn page_range(&self, page: u64) -> Option<(usize, usize)> {
        let page = usize::try_from(page).ok()?;
        let end = *self.ends.get(page)?;
        let start = page.checked_sub(1).map_or(0, |previous| self.ends[previous]);
        Some((start, end - start))
    }

    pub fn pages_in(&self, start: usize, count: usize) -> Vec<u64> {
        if count == 0 {
            return Vec::new();
        }
        let Some((first, _)) = self.row(start) else {
            return Vec::new();
        };
        let last_row = start.saturating_add(count - 1).min(self.len() - 1);
        let Some((last, _)) = self.row(last_row) else {
            return Vec::new();
        };
        (first..=last)
            .filter(|page| {
                let index = *page as usize;
                self.ends[index] > index.checked_sub(1).map_or(0, |previous| self.ends[previous])
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_preserve_short_empty_and_saturated_page_offsets() {
        assert_eq!(page_row_starts_from_counts(&[2, 0, 1, 3]), [1, 3, 3, 4]);
        assert_eq!(page_row_starts_from_counts(&[usize::MAX, 1]), [1, usize::MAX]);
        assert!(page_row_starts_from_counts(&[]).is_empty());
    }

    #[test]
    fn maps_rows_across_short_and_empty_pages() {
        let index = PageIndex::new(&[2, 0, 1, 3]);
        assert_eq!(index.len(), 6);
        assert_eq!(index.row(0), Some((0, 0)));
        assert_eq!(index.row(1), Some((0, 1)));
        assert_eq!(index.row(2), Some((2, 0)));
        assert_eq!(index.row(3), Some((3, 0)));
        assert_eq!(index.row(5), Some((3, 2)));
        assert_eq!(index.row(6), None);
    }

    #[test]
    fn maps_many_pages_without_a_per_row_index() {
        let counts = vec![5_000; 4_096];
        let index = PageIndex::new(&counts);
        assert_eq!(index.len(), 20_480_000);
        assert_eq!(index.row(20_479_999), Some((4_095, 4_999)));
    }

    #[test]
    fn viewport_crosses_short_and_empty_pages_without_requesting_empty_pages() {
        let index = PageIndex::new(&[2, 0, 1, 3]);
        assert_eq!(index.pages_in(1, 3), [0, 2, 3]);
        assert_eq!(index.pages_in(2, 1), [2]);
        assert_eq!(index.pages_in(5, 100), [3]);
        assert!(index.pages_in(6, 1).is_empty());
        assert!(index.pages_in(0, 0).is_empty());
    }
}
