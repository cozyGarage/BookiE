use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use bookie_core::QueryResult;

#[derive(Clone)]
pub struct ResidentPageStore(
    Arc<Mutex<HashMap<u64, ResidentPage>>>,
    crate::stream_page_budget::StreamPageBudget,
);

struct ResidentPage {
    result: Arc<QueryResult>,
    lease: crate::stream_page_budget::StreamPageLease,
    cached: bool,
    visible: usize,
}

impl std::fmt::Debug for ResidentPageStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ResidentPageStore")
    }
}

impl Default for ResidentPageStore {
    fn default() -> Self {
        Self::with_budget(crate::stream_page_budget::StreamPageBudget::default())
    }
}

impl ResidentPageStore {
    pub fn with_budget(budget: crate::stream_page_budget::StreamPageBudget) -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())), budget)
    }

    pub fn with_shared_budget(&self) -> Self {
        Self::with_budget(self.1.clone())
    }

    pub fn from_pages(pages: impl IntoIterator<Item = (u64, Arc<QueryResult>)>) -> Self {
        let budget = crate::stream_page_budget::StreamPageBudget::default();
        Self(
            Arc::new(Mutex::new(
                pages
                    .into_iter()
                    .filter_map(|(index, page)| {
                        budget.retain(&page).map(|lease| {
                            (
                                index,
                                ResidentPage {
                                    result: page,
                                    lease,
                                    cached: true,
                                    visible: 0,
                                },
                            )
                        })
                    })
                    .collect(),
            )),
            budget,
        )
    }

    pub fn insert(
        &self,
        index: u64,
        page: Arc<QueryResult>,
        lease: crate::stream_page_budget::StreamPageLease,
        cached: bool,
    ) -> Arc<QueryResult> {
        let mut pages = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = pages.get_mut(&index) {
            existing.cached |= cached;
            return existing.result.clone();
        }
        pages.insert(
            index,
            ResidentPage {
                result: page.clone(),
                lease,
                cached,
                visible: 0,
            },
        );
        page
    }

    pub fn remove(&self, index: u64) {
        let mut pages = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(page) = pages.get_mut(&index) {
            page.cached = false;
            if page.visible == 0 {
                pages.remove(&index);
            }
        }
    }

    pub fn get_with_lease(&self, index: u64) -> Option<(Arc<QueryResult>, crate::stream_page_budget::StreamPageLease)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&index)
            .map(|page| (page.result.clone(), page.lease.clone()))
    }

    pub fn protect(&self, index: u64) {
        if let Some(page) = self.0.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&index) {
            page.visible = page.visible.saturating_add(1);
        }
    }

    pub fn unprotect(&self, index: u64) {
        let mut pages = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let remove = pages.get_mut(&index).is_some_and(|page| {
            page.visible = page.visible.saturating_sub(1);
            page.visible == 0 && !page.cached
        });
        if remove {
            pages.remove(&index);
        }
    }

    pub fn reserve(&self, bytes: usize) -> Option<crate::stream_page_budget::StreamPageLease> {
        self.1.reserve(bytes)
    }

    pub fn retain(&self, page: &Arc<QueryResult>) -> Option<crate::stream_page_budget::StreamPageLease> {
        self.1.retain(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Arc<QueryResult> {
        Arc::new(QueryResult {
            columns: vec![],
            rows: vec![vec![bookie_core::Value::Int(1)]].into(),
            truncated: false,
        })
    }

    #[test]
    fn a_checked_out_page_keeps_its_budget_after_cache_removal() {
        let page = page();
        let bytes = page.estimated_row_bytes();
        let budget = crate::stream_page_budget::StreamPageBudget::new(bytes);
        let store = ResidentPageStore::with_budget(budget.clone());
        store.insert(0, page.clone(), budget.retain(&page).unwrap(), true);

        let retained = store.get_with_lease(0).unwrap();
        store.remove(0);
        assert!(store.get_with_lease(0).is_none());
        assert_eq!(budget.used_bytes(), bytes);
        assert!(budget.retain(&page).is_some());
        drop(retained);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn a_visible_page_keeps_its_budget_lease_after_cache_eviction() {
        let page = page();
        let budget = crate::stream_page_budget::StreamPageBudget::new(page.estimated_row_bytes());
        let store = ResidentPageStore::with_budget(budget.clone());
        store.insert(0, page.clone(), budget.retain(&page).expect("page lease"), true);
        store.protect(0);
        store.remove(0);

        assert_eq!(budget.used_bytes(), page.estimated_row_bytes());
        assert!(store.get_with_lease(0).is_some());
        store.unprotect(0);
        assert!(store.get_with_lease(0).is_none());
    }

    #[test]
    fn restoring_a_cached_page_preserves_cache_ownership_after_the_view_closes() {
        let page = page();
        let budget = crate::stream_page_budget::StreamPageBudget::new(page.estimated_row_bytes());
        let store = ResidentPageStore::with_budget(budget.clone());
        store.insert(0, page.clone(), budget.retain(&page).expect("cache lease"), true);
        store.protect(0);
        store.insert(0, page.clone(), budget.retain(&page).expect("view lease"), false);
        store.protect(0);
        store.unprotect(0);
        assert!(store.get_with_lease(0).is_some());
        store.remove(0);
        assert!(store.get_with_lease(0).is_some());
        store.unprotect(0);
        assert!(store.get_with_lease(0).is_none());
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn restored_cached_page_remains_available_after_its_last_view_closes() {
        let page = page();
        let budget = crate::stream_page_budget::StreamPageBudget::new(page.estimated_row_bytes());
        let store = ResidentPageStore::with_budget(budget.clone());
        store.insert(0, page.clone(), budget.retain(&page).unwrap(), true);
        store.insert(0, page.clone(), budget.retain(&page).unwrap(), false);
        store.protect(0);
        store.unprotect(0);
        assert!(store.get_with_lease(0).is_some());
        store.remove(0);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn a_second_decode_does_not_replace_a_page_held_by_an_existing_view() {
        let first = page();
        let second = page();
        let budget = crate::stream_page_budget::StreamPageBudget::new(first.estimated_row_bytes() * 2);
        let store = ResidentPageStore::with_budget(budget.clone());
        store.insert(0, first.clone(), budget.retain(&first).unwrap(), false);
        store.protect(0);
        store.insert(0, second.clone(), budget.retain(&second).unwrap(), false);
        assert!(Arc::ptr_eq(&store.get_with_lease(0).unwrap().0, &first));
        assert_eq!(budget.used_bytes(), first.estimated_row_bytes());
        store.unprotect(0);
        assert_eq!(budget.used_bytes(), 0);
    }
}
