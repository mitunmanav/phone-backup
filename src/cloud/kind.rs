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

/// The app's IDs with each company, which prove to the company that a sign-in is for this app.
/// They are not in the source code: the release build gets them from the repository's secrets
/// (docs/CLOUD-DEV.md), so copies built from the source cannot use this app's name and limits.
/// An empty ID means this build cannot sign in to that company.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppIds {
    pub google: String,
    /// Google gives desktop apps a "secret" too, and says it is not one: it ships in the app.
    pub google_secret: String,
    pub microsoft: String,
    pub dropbox: String,
}

impl AppIds {
    /// The IDs this build was made with.
    pub fn built_in() -> AppIds {
        let id = |v: Option<&str>| v.unwrap_or("").trim().to_string();
        AppIds {
            google: id(option_env!("PB_GOOGLE_CLIENT_ID")),
            google_secret: id(option_env!("PB_GOOGLE_CLIENT_SECRET")),
            microsoft: id(option_env!("PB_MICROSOFT_CLIENT_ID")),
            dropbox: id(option_env!("PB_DROPBOX_APP_KEY")),
        }
    }

    /// True when this build can sign in to `kind`.
    pub fn has(&self, kind: Kind) -> bool {
        !match kind {
            Kind::GoogleDrive => &self.google,
            Kind::OneDrive => &self.microsoft,
            Kind::Dropbox => &self.dropbox,
        }
        .is_empty()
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
    fn a_build_knows_which_clouds_it_can_sign_in_to() {
        let ids = AppIds {
            google: "g".into(),
            ..AppIds::default()
        };
        assert!(ids.has(Kind::GoogleDrive));
        assert!(!ids.has(Kind::OneDrive));
        assert!(!ids.has(Kind::Dropbox));
    }

    #[test]
    fn each_cloud_names_a_folder_of_its_own() {
        assert_eq!(Kind::GoogleDrive.folder(), "My Drive > Phone Backup");
        assert_eq!(Kind::Dropbox.folder(), "Apps > Phone Backup");
        assert!(Kind::ALL.iter().all(|k| k.free_gb() > 0));
    }
}
