//! Cloud copies: sending backups to the user's own Google Drive, OneDrive or Dropbox, and
//! getting them back. Nothing of ours sits in between: the app talks only to the company the
//! user signed in to, and only while a send, download, check or clean-up runs.

mod claim;
mod direct;
mod dropbox;
mod error;
mod fetch;
mod gdrive;
mod hash;
mod http;
#[cfg(all(target_os = "linux", feature = "gui"))]
mod keyring;
mod kind;
mod manifest;
mod metered;
mod onedrive;
mod open;
mod plan;
mod remote;
mod secret;
mod send;
mod signin;
#[cfg(test)]
mod test_server;

pub use claim::{CLOUD_LOCK, Claim};
pub use direct::{Released, may_leave, release_sent};
pub use dropbox::{DROPBOX_PORT, Dropbox, DropboxEndpoints};
pub use error::CloudError;
pub use fetch::{CloudCheck, Parts, check_cloud, download_backup, download_place};
pub use gdrive::{GoogleDrive, GoogleEndpoints};
pub(crate) use hash::base64;
pub use kind::{AppIds, Kind};
pub use manifest::{
    Checked, MANIFEST, MANIFEST_SIG, Manifest, Record, check_manifest, sign_manifest,
};
pub use metered::metered;
pub use onedrive::{MicrosoftEndpoints, OneDrive};
pub use open::{access_page, connect, saved};
pub use plan::{Local, Plan, Upload, plan, record_of};
pub use remote::{Entry, NoResume, PrintKind, Remote, Resume, Source, Space};
pub use secret::Vault;
pub use send::{SENDING, Sent, VaultResume, folder_of, send_backup, send_file};
pub use signin::open_browser;
