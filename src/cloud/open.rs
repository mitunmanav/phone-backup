//! Opening a cloud by its kind, with the companies' real addresses: the one way the window
//! reaches a cloud, so it never names one company's code.

use crate::cloud::{
    AppIds, CloudError, Dropbox, DropboxEndpoints, GoogleDrive, GoogleEndpoints, Kind,
    MicrosoftEndpoints, OneDrive, Remote, Vault,
};

/// Signs in to `kind` in the browser, opened with `open`, keeps the sign-in in `vault` and
/// gives the account. Stops waiting once `cancelled` says so.
pub fn connect(
    kind: Kind,
    ids: &AppIds,
    vault: &Vault,
    open: &dyn Fn(&str) -> Result<(), String>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Box<dyn Remote>, CloudError> {
    Ok(match kind {
        Kind::GoogleDrive => Box::new(GoogleDrive::connect(
            ids,
            GoogleEndpoints::real(),
            vault,
            open,
            cancelled,
        )?),
        Kind::OneDrive => Box::new(OneDrive::connect(
            ids,
            MicrosoftEndpoints::real(),
            vault,
            open,
            cancelled,
        )?),
        Kind::Dropbox => Box::new(Dropbox::connect(
            ids,
            DropboxEndpoints::real(),
            vault,
            open,
            cancelled,
        )?),
    })
}

/// The account `account` of `kind`, signed in earlier, with its sign-in in `vault`.
pub fn saved(kind: Kind, ids: &AppIds, vault: &Vault, account: &str) -> Box<dyn Remote> {
    match kind {
        Kind::GoogleDrive => Box::new(GoogleDrive::saved(
            ids,
            GoogleEndpoints::real(),
            vault,
            account,
        )),
        Kind::OneDrive => Box::new(OneDrive::saved(
            ids,
            MicrosoftEndpoints::real(),
            vault,
            account,
        )),
        Kind::Dropbox => Box::new(Dropbox::saved(
            ids,
            DropboxEndpoints::real(),
            vault,
            account,
        )),
    }
}

/// Where the company lets the user take away the app's access, for the Sign out dialog.
pub fn access_page(kind: Kind) -> &'static str {
    match kind {
        Kind::GoogleDrive => "https://myaccount.google.com/connections",
        Kind::OneDrive => "https://account.live.com/consent/Manage",
        Kind::Dropbox => "https://www.dropbox.com/account/connected_apps",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_account_opens_as_its_own_kind() {
        let vault = Vault::in_memory();
        for kind in Kind::ALL {
            let cloud = saved(kind, &AppIds::default(), &vault, "anna@example.com");
            assert_eq!(cloud.kind(), kind);
            assert_eq!(cloud.account(), "anna@example.com");
        }
    }

    #[test]
    fn a_build_without_an_app_id_says_so_before_opening_the_browser() {
        let vault = Vault::in_memory();
        for kind in Kind::ALL {
            let opened = std::cell::Cell::new(false);
            let r = connect(
                kind,
                &AppIds::default(),
                &vault,
                &|_| {
                    opened.set(true);
                    Ok(())
                },
                &|| true,
            );
            let Err(e) = r else {
                panic!("{kind:?} signed in without an app ID")
            };
            assert!(e.to_string().contains("app ID"), "{e}");
            assert!(!opened.get());
        }
    }

    #[test]
    fn every_access_page_is_the_companys_own_https_site() {
        for kind in Kind::ALL {
            assert!(access_page(kind).starts_with("https://"));
        }
    }
}
