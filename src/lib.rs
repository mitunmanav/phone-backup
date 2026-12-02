//! Phone Backup's work that needs no window: backing up an Android phone, restoring it, password
//! protection, exports and the Tools page's jobs. The window program in `src/app` is built on it.

pub mod backup;
pub mod export;
pub mod tools;
