static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn take() -> tokio::sync::MutexGuard<'static, ()> {
    TURN.lock().await
}

pub fn is_held() -> bool {
    TURN.try_lock().is_err()
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn take_holds_the_global_turn_until_the_guard_is_dropped() {
        let guard = super::take().await;
        assert!(super::is_held());
        drop(guard);
        assert!(!super::is_held());
    }
}
