//! Where a cloud sign-in is kept on this computer, never in a settings file, a log or a backup.
//! On Windows it is Credential Manager, under the user's own Windows login: the user can see each
//! entry in Control Panel > Credential Manager > Windows Credentials, and deleting it there signs
//! the app out. On Linux it is the desktop's keyring (`keyring.rs`).

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

/// What every entry's name starts with, so the user can tell the app's entries in the list.
const PREFIX: &str = "PhoneBackup/";
/// The most bytes Credential Manager keeps in one entry (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
const MOST_PER_ENTRY: usize = 2560;
/// What one entry holds of a longer secret: the rest goes in entries named `<name>#2`, `#3`...
/// Room is left in the first for the count of parts.
const PART: usize = 2048;

/// The raw store of named byte strings under the vault.
pub(super) trait Blobs: Send + Sync {
    fn put(&self, target: &str, blob: &[u8]) -> io::Result<()>;
    /// The blob, or None when there is no entry of that name.
    fn get(&self, target: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>>;
    /// Removes the entry; one that is not there counts as removed.
    fn remove(&self, target: &str) -> io::Result<()>;
}

/// The sign-ins kept on this computer, each under a name such as `gdrive/anna@gmail.com`.
#[derive(Clone)]
pub struct Vault {
    blobs: Arc<dyn Blobs>,
}

impl Vault {
    /// This computer's own store of passwords: Credential Manager on Windows, the desktop's
    /// keyring on Linux. Elsewhere, and in the library built without the window, a vault that
    /// keeps nothing and says so.
    pub fn on_this_computer() -> Vault {
        #[cfg(all(target_os = "linux", feature = "gui"))]
        let blobs: Arc<dyn Blobs> = Arc::new(super::keyring::Keyring);
        #[cfg(not(all(target_os = "linux", feature = "gui")))]
        let blobs: Arc<dyn Blobs> = Arc::new(WinCred);
        Vault { blobs }
    }

    /// A vault kept in memory alone, with Credential Manager's size limit, for tests.
    pub fn in_memory() -> Vault {
        Vault {
            blobs: Arc::new(Memory::default()),
        }
    }

    /// Keeps `value` under `name`, in as many entries as it needs, replacing what was there.
    pub fn save(&self, name: &str, value: &str) -> Result<(), String> {
        let target = target(name);
        let parts: Vec<&[u8]> = if value.is_empty() {
            vec![&[]]
        } else {
            value.as_bytes().chunks(PART).collect()
        };
        let old = self.count(&target).unwrap_or(1);
        // The later parts first, then the first, which names their count: until it is saved, a
        // read still finds the old first part, and the old parts it counts are still there
        // unless this save wrote them anew.
        for (n, part) in parts.iter().enumerate().skip(1) {
            self.blobs
                .put(&part_name(&target, n + 1), part)
                .map_err(cannot_save)?;
        }
        let mut first = Zeroizing::new(format!("{}\n", parts.len()).into_bytes());
        first.extend_from_slice(parts[0]);
        self.blobs.put(&target, &first).map_err(cannot_save)?;
        for n in parts.len() + 1..=old {
            let _ = self.blobs.remove(&part_name(&target, n));
        }
        Ok(())
    }

    /// What was kept under `name`, or None when nothing was, or a part of it is missing.
    pub fn read(&self, name: &str) -> Option<Zeroizing<String>> {
        let target = target(name);
        let first = self.blobs.get(&target).ok()??;
        let (count, rest) = split_count(&first)?;
        let mut value = Zeroizing::new(rest.to_vec());
        for n in 2..=count {
            value.extend_from_slice(&self.blobs.get(&part_name(&target, n)).ok()??);
        }
        String::from_utf8(value.to_vec()).ok().map(Zeroizing::new)
    }

    /// Removes everything kept under `name`.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        let target = target(name);
        let count = self.count(&target).unwrap_or(1);
        self.blobs
            .remove(&target)
            .map_err(|e| format!("Could not remove the saved sign-in from {STORE}: {e}."))?;
        for n in 2..=count {
            let _ = self.blobs.remove(&part_name(&target, n));
        }
        Ok(())
    }

    /// How many parts the entry `target` was saved in.
    fn count(&self, target: &str) -> Option<usize> {
        let first = self.blobs.get(target).ok()??;
        split_count(&first).map(|(n, _)| n)
    }
}

fn target(name: &str) -> String {
    format!("{PREFIX}{name}")
}

fn part_name(target: &str, n: usize) -> String {
    format!("{target}#{n}")
}

/// The count of parts at the start of a first part, and the rest of it.
fn split_count(first: &[u8]) -> Option<(usize, &[u8])> {
    let end = first.iter().position(|&b| b == b'\n')?;
    let count = std::str::from_utf8(&first[..end]).ok()?.parse().ok()?;
    (count >= 1).then_some((count, &first[end + 1..]))
}

/// This computer's store of passwords, as the user knows it.
#[cfg(not(target_os = "linux"))]
const STORE: &str = "Windows Credential Manager";
#[cfg(target_os = "linux")]
const STORE: &str = "the desktop's keyring";

fn cannot_save(e: io::Error) -> String {
    format!("Could not save the sign-in in {STORE}: {e}.")
}

/// Entries in memory, refusing what Credential Manager would refuse.
#[derive(Default)]
struct Memory(Mutex<BTreeMap<String, Vec<u8>>>);

impl Blobs for Memory {
    fn put(&self, target: &str, blob: &[u8]) -> io::Result<()> {
        if blob.len() > MOST_PER_ENTRY {
            return Err(io::Error::other("the entry is too big"));
        }
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(target.into(), blob.to_vec());
        Ok(())
    }

    fn get(&self, target: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Ok(map.get(target).cloned().map(Zeroizing::new))
    }

    fn remove(&self, target: &str) -> io::Result<()> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(target);
        Ok(())
    }
}

/// Windows Credential Manager, as generic credentials kept on this computer only.
#[cfg_attr(all(target_os = "linux", feature = "gui"), allow(dead_code))]
struct WinCred;

#[cfg(windows)]
impl Blobs for WinCred {
    fn put(&self, target: &str, blob: &[u8]) -> io::Result<()> {
        use windows_sys::Win32::Security::Credentials::*;
        let mut name = wide(target);
        let mut user = wide("Phone Backup");
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            UserName: user.as_mut_ptr(),
            CredentialBlobSize: u32::try_from(blob.len()).map_err(io::Error::other)?,
            CredentialBlob: blob.as_ptr().cast_mut(),
            // This computer only: never carried to other computers with a roaming profile.
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` points into buffers that outlive the call, and
        // CredWriteW copies what it keeps.
        match unsafe { CredWriteW(&cred, 0) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    fn get(&self, target: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        use windows_sys::Win32::Security::Credentials::*;
        let name = wide(target);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `name` ends in a nul; CredReadW sets `found` to memory CredFree releases.
        if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(NOT_FOUND) => Ok(None),
                _ => Err(e),
            };
        }
        // SAFETY: CredReadW succeeded, so `found` points to a credential whose blob has
        // CredentialBlobSize bytes; they are copied before CredFree.
        let blob = unsafe {
            let cred = &*found;
            let bytes = if cred.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
                    .to_vec()
            };
            CredFree(found.cast());
            bytes
        };
        Ok(Some(Zeroizing::new(blob)))
    }

    fn remove(&self, target: &str) -> io::Result<()> {
        use windows_sys::Win32::Security::Credentials::*;
        let name = wide(target);
        // SAFETY: `name` ends in a nul.
        if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(NOT_FOUND) {
                return Err(e);
            }
        }
        Ok(())
    }
}

/// ERROR_NOT_FOUND: no entry of that name.
#[cfg(windows)]
const NOT_FOUND: i32 = 1168;

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(not(windows))]
impl Blobs for WinCred {
    fn put(&self, _: &str, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other(
            "this copy of the app has no place to keep a sign-in",
        ))
    }

    fn get(&self, _: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(None)
    }

    fn remove(&self, _: &str) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_sign_in_reads_back_until_it_is_deleted() {
        let vault = Vault::in_memory();

        vault.save("gdrive/anna@gmail.com", "refresh-key").unwrap();
        assert_eq!(
            vault
                .read("gdrive/anna@gmail.com")
                .as_deref()
                .map(|s| s.as_str()),
            Some("refresh-key")
        );
        assert!(vault.read("dropbox/anna@gmail.com").is_none());

        vault.delete("gdrive/anna@gmail.com").unwrap();
        assert!(vault.read("gdrive/anna@gmail.com").is_none());
        vault.delete("gdrive/anna@gmail.com").unwrap();
    }

    #[test]
    fn a_key_longer_than_one_entry_is_kept_in_parts_and_read_whole() {
        let vault = Vault::in_memory();
        // Microsoft's refresh keys can run to several thousand characters.
        let long: String = (0..6000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();

        vault.save("onedrive/a@outlook.com", &long).unwrap();
        assert_eq!(
            vault
                .read("onedrive/a@outlook.com")
                .as_deref()
                .map(|s| s.as_str()),
            Some(long.as_str())
        );

        // A shorter key later leaves no old parts behind.
        vault.save("onedrive/a@outlook.com", "short").unwrap();
        assert_eq!(
            vault
                .read("onedrive/a@outlook.com")
                .as_deref()
                .map(|s| s.as_str()),
            Some("short")
        );
        vault.delete("onedrive/a@outlook.com").unwrap();
        let left = match vault
            .blobs
            .get(&part_name(&target("onedrive/a@outlook.com"), 3))
        {
            Ok(found) => found.is_some(),
            Err(_) => true,
        };
        assert!(!left);
    }

    #[test]
    fn a_missing_part_reads_as_no_sign_in_not_half_a_key() {
        let vault = Vault::in_memory();
        vault.save("dropbox/x", &"k".repeat(5000)).unwrap();

        vault
            .blobs
            .remove(&part_name(&target("dropbox/x"), 2))
            .unwrap();

        assert!(vault.read("dropbox/x").is_none());
    }

    #[test]
    fn entries_are_named_so_the_user_can_tell_them() {
        assert_eq!(
            target("gdrive/anna@gmail.com"),
            "PhoneBackup/gdrive/anna@gmail.com"
        );
    }

    /// Writes, reads and removes a real Credential Manager entry.
    #[cfg(windows)]
    #[test]
    fn credential_manager_keeps_and_removes_an_entry() {
        let vault = Vault::on_this_computer();
        let name = format!("test/{}", std::process::id());

        vault.save(&name, &"x".repeat(3000)).unwrap();
        assert_eq!(vault.read(&name).map(|s| s.len()), Some(3000));
        vault.delete(&name).unwrap();
        assert!(vault.read(&name).is_none());
    }
}
