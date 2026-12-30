//! Password-protected backups: encryption, keys, recovery keys and sealing files.

pub mod crypt;
mod lists;
mod lock;
mod protect;
mod recovery;

pub use lists::{ListCheck, SIGNED_LISTS};
pub(crate) use lists::{
    check_list, check_list_inside, forget_signature, save_signed, sign_missing,
};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use lock::fuzz_lock;
pub use lock::{
    CHANGED, LOCK, LOCK_COPY, Lock, Pending, Scope, UNFINISHED, change_password,
    changed_since_unlock, finished_lock_of, forget, forget_keys, forget_keys_now, has_password,
    hex, key, key_of, lock_of, locked, set_password, set_scope, to_finish_signing, unlock,
};
pub(crate) use lock::{settings as key_settings, unhex};
pub use protect::{protect, protect_until, relist, unprotect};
pub use recovery::{has_recovery, make_recovery, unlock_with_recovery};
