//! The clouds a backup can be sent to, and what the user is told about each.

/// One of the companies whose cloud a backup can go to. Each lets the app use only a folder of
/// its own, so the app never sees the rest of the user's files there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    GoogleDrive,
    OneDrive,
    Dropbox,
}

impl Kind {
    /// Every cloud, in the order the Settings page shows them.
    pub const ALL: [Kind; 3] = [Kind::GoogleDrive, Kind::OneDrive, Kind::Dropbox];

    /// The company's own name for it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::GoogleDrive => "Google Drive",
            Kind::OneDrive => "OneDrive",
            Kind::Dropbox => "Dropbox",
        }
    }

    /// The company whose terms and servers it is.
    pub fn company(self) -> &'static str {
        match self {
            Kind::GoogleDrive => "Google",
            Kind::OneDrive => "Microsoft",
            Kind::Dropbox => "Dropbox",
        }
    }

    /// Where the user finds the backups in the company's own app or website.
    pub fn folder(self) -> &'static str {
        match self {
            Kind::GoogleDrive => "My Drive > Phone Backup",
            Kind::OneDrive | Kind::Dropbox => "Apps > Phone Backup",
        }
    }

    /// The free space the company gives every account, in gigabytes.
    pub fn free_gb(self) -> u32 {
        match self {
            Kind::GoogleDrive => 15,
            Kind::OneDrive => 5,
            Kind::Dropbox => 2,
        }
    }

    /// A short word for it in settings and in the names of saved sign-ins. Never changes, as
    /// saved settings name a cloud by it.
    pub fn key(self) -> &'static str {
        match self {
            Kind::GoogleDrive => "gdrive",
            Kind::OneDrive => "onedrive",
            Kind::Dropbox => "dropbox",
        }
    }

    /// The cloud a [`Kind::key`] names.
    pub fn from_key(key: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cloud_is_found_again_by_its_key() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_key(kind.key()), Some(kind));
        }
        assert_eq!(Kind::from_key("icloud"), None);
        assert_eq!(Kind::from_key(""), None);
    }

    #[test]
    fn each_cloud_names_a_folder_of_its_own() {
        assert_eq!(Kind::GoogleDrive.folder(), "My Drive > Phone Backup");
        assert_eq!(Kind::Dropbox.folder(), "Apps > Phone Backup");
        assert!(Kind::ALL.iter().all(|k| k.free_gb() > 0));
    }
}
