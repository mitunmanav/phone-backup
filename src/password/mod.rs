//! Password-protected backups: encryption, keys, recovery keys and sealing files.

pub mod crypt;
mod lock;
mod protect;
mod recovery;

#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use lock::fuzz_lock;
pub use lock::{
    CHANGED, LOCK, LOCK_COPY, Lock, Pending, Scope, UNFINISHED, change_password,
    changed_since_unlock, finished_lock_of, forget, forget_keys, forget_keys_now, has_password,
    hex, key, key_of, lock_of, locked, set_password, set_scope, unlock,
};
pub(crate) use lock::{settings as key_settings, unhex};
pub use protect::{protect, protect_until, relist, unprotect};
pub use recovery::{has_recovery, make_recovery, unlock_with_recovery};
