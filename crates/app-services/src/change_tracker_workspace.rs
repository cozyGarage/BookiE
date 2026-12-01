use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use uuid::Uuid;

use crate::change_tracker::TabChangeTracker;

#[derive(Clone, Debug, Default)]
pub struct WorkspaceChangeTrackers(Rc<RefCell<HashMap<Uuid, TabChangeTracker>>>);

impl WorkspaceChangeTrackers {
    pub fn open_tab(&self, id: Uuid) {
        self.0.borrow_mut().entry(id).or_default();
    }

    pub fn close_tab(&self, id: Uuid) {
        self.0.borrow_mut().remove(&id);
    }

    pub fn with_tab<R>(&self, id: Uuid, f: impl FnOnce(&mut TabChangeTracker) -> R) -> Option<R> {
        self.0.borrow_mut().get_mut(&id).map(f)
    }

    pub fn with_tab_ref<R>(&self, id: Uuid, f: impl FnOnce(&TabChangeTracker) -> R) -> Option<R> {
        self.0.borrow().get(&id).map(f)
    }

    pub fn any_pending_in(&self, ids: impl IntoIterator<Item = Uuid>) -> bool {
        let trackers = self.0.borrow();
        ids.into_iter()
            .any(|id| trackers.get(&id).is_some_and(TabChangeTracker::has_pending))
    }

    pub fn pending_among(&self, ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
        let trackers = self.0.borrow();
        ids.into_iter()
            .filter(|id| trackers.get(id).is_some_and(TabChangeTracker::has_pending))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_core::Value;

    #[test]
    fn workspaces_isolate_edits_and_release_their_trackers() {
        let id = Uuid::new_v4();
        let first = WorkspaceChangeTrackers::default();
        let second = WorkspaceChangeTrackers::default();
        first.open_tab(id);
        second.open_tab(id);
        first.with_tab(id, |tracker| tracker.track_insert(vec![Value::Int(4)]));
        assert!(first.any_pending_in([id]));
        assert!(!second.any_pending_in([id]));
        let shared = first.clone();
        let weak = Rc::downgrade(&first.0);
        drop(first);
        assert_eq!(shared.pending_among([id]), vec![id]);
        shared.close_tab(id);
        assert!(shared.with_tab_ref(id, |_| ()).is_none());
        assert!(shared.with_tab(id, |_| ()).is_none());
        assert!(second.with_tab_ref(id, |_| ()).is_some());
        drop(shared);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn reopening_a_tab_keeps_its_pending_edits() {
        let store = WorkspaceChangeTrackers::default();
        let id = Uuid::new_v4();
        store.open_tab(id);
        store.with_tab(id, |tracker| tracker.track_insert(vec![Value::Int(1)]));
        store.open_tab(id);
        assert!(store.any_pending_in([id]));
        store.close_tab(id);
        assert!(!store.any_pending_in([id]));
    }
}
