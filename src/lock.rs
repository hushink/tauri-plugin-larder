//! Poison-tolerant lock helpers.
//!
//! The plugin is long-lived application state. A panic while one command holds
//! a lock must not turn every later command into a panic, so these helpers
//! recover the inner value instead of propagating `PoisonError`.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Mutex, RwLock};

    #[test]
    fn poisoned_mutexes_are_recovered() {
        let mutex = Mutex::new(1);
        let poisoned = catch_unwind(AssertUnwindSafe(|| {
            let _guard = mutex.lock().expect("initial lock");
            panic!("poison the mutex");
        }));

        assert!(poisoned.is_err());
        assert_eq!(*super::lock(&mutex), 1);
    }

    #[test]
    fn poisoned_rwlocks_are_recovered() {
        let lock = RwLock::new(1);
        let poisoned = catch_unwind(AssertUnwindSafe(|| {
            let _guard = lock.write().expect("initial write");
            panic!("poison the rwlock");
        }));

        assert!(poisoned.is_err());
        assert_eq!(*super::read(&lock), 1);
        *super::write(&lock) = 2;
        assert_eq!(*super::read(&lock), 2);
    }
}
