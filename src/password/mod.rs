//! Password-protected backups: encryption, keys, recovery keys and sealing files.

pub mod crypt;
mod lists;
mod lock;
mod protect;
mod recovery;

pub use lists::{ListCheck, SIGNED_LISTS};
pub(crate) use lists::{check_list, forget_signatures_of, save_all_signed, save_signed};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use lock::fuzz_lock;
pub use lock::{
    CHANGED, LOCK, LOCK_COPY, Lock, Pending, Scope, UNFINISHED, change_password,
    changed_since_unlock, finished_lock_of, forget, forget_keys, forget_keys_now, has_password,
    hex, key, key_of, lock_of, locked, set_password, set_scope, to_finish_signing, unlock,
};
pub(crate) use lock::{
    sealed_without_lock, settings as key_settings, sign_lists, times_locked, unhex,
};
pub use protect::{protect, protect_until, relist, unprotect};
pub use recovery::{has_recovery, make_recovery, unlock_with_recovery};
