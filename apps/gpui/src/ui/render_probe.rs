use std::cell::RefCell;
use std::collections::BTreeMap;

#[cfg(test)]
thread_local! {
    static HITS: RefCell<BTreeMap<&'static str, usize>> = const { RefCell::new(BTreeMap::new()) };
}

pub(crate) fn hit(part: &'static str) {
    HITS.with(|hits| *hits.borrow_mut().entry(part).or_default() += 1);
}

pub(crate) fn take() -> BTreeMap<&'static str, usize> {
    HITS.with(|hits| std::mem::take(&mut *hits.borrow_mut()))
}
