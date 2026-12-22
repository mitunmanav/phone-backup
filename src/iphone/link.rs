//! The one way the rest of the app talks to an iPhone, so tests use a fake one and the library
//! underneath can change without touching anything else.

use std::io::Read;
use std::path::Path;

/// What an iPhone says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    /// Its unique ID (UDID): Apple's backup of it is kept in a folder of this name.
    pub udid: String,
    /// The name the owner gave it, such as "Asha's iPhone".
    pub name: String,
    /// Apple's model code, such as "iPhone15,2".
    pub model: String,
    /// The iOS version, such as "18.2".
    pub ios: String,
    /// The iPhone's own backup password is on: its Apple backups are encrypted, and hold call
    /// history.
    pub encrypts: bool,
}

/// One photo or video in the iPhone's Camera Roll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    /// Its path below `/DCIM` on the iPhone, such as `100APPLE/IMG_0001.HEIC`.
    pub path: String,
    pub size: u64,
}

/// How far the iPhone's Apple backup has got, as the iPhone tells it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    /// Percent done, 0 to 100, or below 0 while the iPhone has not said.
    pub percent: f64,
    /// Bytes received so far.
    pub bytes: u64,
}

/// An iPhone plugged into this computer, trusted, and reached through Apple's service.
pub trait Iphone {
    fn details(&self) -> Result<Details, String>;

    /// Has the iPhone send its Apple backup into `apple_root`, where it is kept as
    /// `apple_root/<udid>/`, the files the last one left there updated in place. `progress` is
    /// called as it goes; when it returns false the backup stops. Err, in words for the user,
    /// when the iPhone refused or went away.
    fn apple_backup(
        &self,
        apple_root: &Path,
        progress: &dyn Fn(Progress) -> bool,
    ) -> Result<(), String>;

    /// Turns on the iPhone's own backup password, `password`. The iPhone asks for its passcode
    /// to allow it.
    fn set_backup_password(&self, apple_root: &Path, password: &str) -> Result<(), String>;

    /// Every photo and video in the Camera Roll that is on the iPhone itself.
    fn camera_roll(&self) -> Result<Vec<Photo>, String>;

    /// The bytes of the photo or video at `path` (as [`Photo::path`] gives it).
    fn open_photo<'a>(&'a self, path: &str) -> Result<Box<dyn Read + 'a>, String>;
}
