//! One whisper/LLM user at a time. Held for any whisper or LLM work and for every write to a
//! meeting's `live/` folder. The job worker waits for it ([`lock`]); the live worker only
//! takes it when free ([`try_lock`]), so it never delays the queue.

use std::sync::{Mutex, MutexGuard, TryLockError};

static HEAVY: Mutex<()> = Mutex::new(());

/// Blocks until the heavy work slot is free.
pub fn lock() -> MutexGuard<'static, ()> {
    // a panic while holding it must not block processing for good
    HEAVY.lock().unwrap_or_else(|p| p.into_inner())
}

/// The slot if it is free right now.
pub fn try_lock() -> Option<MutexGuard<'static, ()>> {
    match HEAVY.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// True while someone holds the slot.
pub fn is_busy() -> bool {
    try_lock().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_lock_fails_while_held_and_lock_waits() {
        let g = lock();
        assert!(try_lock().is_none());
        assert!(is_busy());
        let waiter = std::thread::spawn(|| {
            let _g = lock();
            true
        });
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!waiter.is_finished(), "lock waits for the holder");
        drop(g);
        assert!(waiter.join().unwrap());
    }
}
