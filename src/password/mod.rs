//! Password-protected backups: encryption, keys, recovery keys and sealing files.

pub mod crypt;
mod lock;
mod protect;

#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use lock::fuzz_lock;
pub use lock::{
    CHANGED, LOCK, LOCK_COPY, Lock, Pending, Scope, change_password, changed_since_unlock, forget,
    forget_keys, forget_keys_now, has_password, has_recovery, hex, key, key_of, lock_of, locked,
    make_recovery, set_password, set_scope, unlock, unlock_with_recovery,
};
pub use protect::{protect, protect_until, relist, unprotect};
