use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) const MAX_IN_FLIGHT_PER_TOKEN: usize = 4;

#[derive(Default)]
pub(crate) struct InFlight {
    counts: Arc<Mutex<HashMap<String, usize>>>,
}

pub(crate) struct InFlightSlot {
    counts: Arc<Mutex<HashMap<String, usize>>>,
    key: String,
}

impl InFlight {
    pub(crate) fn enter(&self, key: &str, cap: usize) -> Result<InFlightSlot, String> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let count = counts.entry(key.to_owned()).or_default();
        if *count >= cap {
            return Err(format!(
                "this token already has {cap} calls running; wait for one to finish"
            ));
        }
        *count += 1;
        Ok(InFlightSlot {
            counts: Arc::clone(&self.counts),
            key: key.to_owned(),
        })
    }
}

impl Drop for InFlightSlot {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = counts.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_capped_while_other_tokens_still_run_and_slots_come_back() {
        let in_flight = InFlight::default();
        let held: Vec<_> = (0..2).map(|_| in_flight.enter("a", 2).unwrap()).collect();
        assert!(
            in_flight.enter("a", 2).is_err(),
            "a third call on the same token is refused"
        );
        let other = in_flight.enter("b", 2).expect("another token is not affected");
        drop(held);
        assert!(in_flight.enter("a", 2).is_ok(), "a finished call frees its slot");
        drop(other);
        assert!(
            in_flight.counts.lock().unwrap().get("b").is_none(),
            "idle tokens leave no entry"
        );
    }
}
