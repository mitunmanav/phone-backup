//! The desktop's keyring on Linux (GNOME Keyring, KDE Wallet and others that speak the Secret
//! Service D-Bus API): a cloud sign-in is kept there under the user's own login, which unlocks
//! it, never in a settings file. The user can see each entry in Passwords and Keys or KWallet
//! Manager, and deleting it there signs the app out.

use futures_executor::block_on;
use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};
use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zeroize::Zeroizing;

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_FACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_FACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_FACE: &str = "org.freedesktop.Secret.Item";
const PROMPT_FACE: &str = "org.freedesktop.Secret.Prompt";
/// How long the keyring may take to answer one call.
const ANSWER: Duration = Duration::from_secs(25);
/// How long the user has to type their keyring password when the desktop asks for it.
const TYPE_PASSWORD: Duration = Duration::from_secs(120);

/// The app's name on each entry, so the keyring tells its entries apart from others'.
const APP: &str = "phone-backup";

/// The keyring, reached again for each call: the app keeps no connection open between sends.
pub(super) struct Keyring;

/// A session with the keyring, in which secrets go over the user's own D-Bus as they are. The
/// bus is private to the user's login, like the keyring itself.
struct Session {
    bus: Connection,
    path: OwnedObjectPath,
}

impl super::secret::Blobs for Keyring {
    fn put(&self, target: &str, blob: &[u8]) -> io::Result<()> {
        let s = Session::open()?;
        let collection: OwnedObjectPath =
            s.call(SERVICE_PATH, SERVICE_FACE, "ReadAlias", &("default",))?;
        if collection.as_str() == "/" {
            return Err(io::Error::other(
                "the keyring has no default place for passwords; open it once in Passwords and Keys or KWallet",
            ));
        }
        if s.locked(collection.as_str(), COLLECTION_FACE)? {
            s.unlock(&[collection.as_ref()], COLLECTION_FACE)?;
        }
        let names = attributes(target);
        let properties: HashMap<&str, Value> = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Value::from(target)),
            ("org.freedesktop.Secret.Item.Attributes", Value::from(names)),
        ]);
        let secret = (
            s.path.as_ref(),
            Vec::<u8>::new(),
            blob.to_vec(),
            "text/plain; charset=utf8",
        );
        let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = s.call(
            collection.as_str(),
            COLLECTION_FACE,
            "CreateItem",
            &(properties, secret, true),
        )?;
        if prompt.as_str() != "/" {
            s.prompt(&prompt)?;
            s.wait_until(|| Ok(!s.search(target)?.0.is_empty()))?;
        }
        Ok(())
    }

    fn get(&self, target: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let s = Session::open()?;
        let (open, shut) = s.search(target)?;
        let item = match (open.first(), shut.first()) {
            (Some(item), _) => item.clone(),
            (None, Some(item)) => {
                s.unlock(&[item.as_ref()], ITEM_FACE)?;
                item.clone()
            }
            (None, None) => return Ok(None),
        };
        let (_, _, value, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
            s.call(item.as_str(), ITEM_FACE, "GetSecret", &(s.path.as_ref(),))?;
        Ok(Some(Zeroizing::new(value)))
    }

    fn remove(&self, target: &str) -> io::Result<()> {
        let s = Session::open()?;
        let (open, shut) = s.search(target)?;
        if !shut.is_empty() {
            let paths: Vec<ObjectPath> = shut.iter().map(|p| p.as_ref()).collect();
            s.unlock(&paths, ITEM_FACE)?;
        }
        for item in open.iter().chain(&shut) {
            let prompt: OwnedObjectPath = s.call(item.as_str(), ITEM_FACE, "Delete", &())?;
            if prompt.as_str() != "/" {
                s.prompt(&prompt)?;
            }
        }
        s.wait_until(|| {
            let (open, shut) = s.search(target)?;
            Ok(open.is_empty() && shut.is_empty())
        })
    }
}

/// The names an entry is found by: the app's, and the entry's own.
fn attributes(target: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", APP), ("target", target)])
}

impl Session {
    fn open() -> io::Result<Session> {
        let builder = zbus::connection::Builder::session().map_err(no_keyring)?;
        let bus = block_on(builder.method_timeout(ANSWER).build()).map_err(no_keyring)?;
        let reply = block_on(bus.call_method(
            Some(SERVICE),
            SERVICE_PATH,
            Some(SERVICE_FACE),
            "OpenSession",
            &("plain", Value::from("")),
        ))
        .map_err(no_keyring)?;
        let (_, path): (OwnedValue, OwnedObjectPath) =
            reply.body().deserialize().map_err(io::Error::other)?;
        Ok(Session { bus, path })
    }

    /// Calls `method` of `face` on the keyring's object `path`, and reads its answer.
    fn call<A, R>(&self, path: &str, face: &str, method: &str, args: &A) -> io::Result<R>
    where
        A: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
    {
        let reply = block_on(
            self.bus
                .call_method(Some(SERVICE), path, Some(face), method, args),
        )
        .map_err(io::Error::other)?;
        reply.body().deserialize().map_err(io::Error::other)
    }

    /// The app's entries named `target`: those open now, and those behind a locked keyring.
    fn search(&self, target: &str) -> io::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)> {
        self.call(
            SERVICE_PATH,
            SERVICE_FACE,
            "SearchItems",
            &(attributes(target),),
        )
    }

    fn locked(&self, path: &str, face: &str) -> io::Result<bool> {
        let value: OwnedValue = self.call(
            path,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(face, "Locked"),
        )?;
        bool::try_from(value).map_err(io::Error::other)
    }

    /// Unlocks `paths`, asking the desktop to show its password box when the keyring needs it,
    /// and waits while the user types.
    fn unlock(&self, paths: &[ObjectPath], face: &str) -> io::Result<()> {
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            self.call(SERVICE_PATH, SERVICE_FACE, "Unlock", &(paths,))?;
        if prompt.as_str() == "/" {
            return Ok(());
        }
        self.prompt(&prompt)?;
        self.wait_until(|| {
            for p in paths {
                if self.locked(p.as_str(), face)? {
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }

    /// Shows the keyring's own question, such as its password box, on the desktop.
    fn prompt(&self, prompt: &OwnedObjectPath) -> io::Result<()> {
        self.call::<_, ()>(prompt.as_str(), PROMPT_FACE, "Prompt", &("",))
    }

    /// Looks every half second until `done`, for as long as the user may take to answer the
    /// keyring's question.
    fn wait_until(&self, done: impl Fn() -> io::Result<bool>) -> io::Result<()> {
        let until = Instant::now() + TYPE_PASSWORD;
        loop {
            if done()? {
                return Ok(());
            }
            if Instant::now() > until {
                return Err(io::Error::other(
                    "the keyring stayed locked; unlock it, then try again",
                ));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn no_keyring(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "no keyring answered ({e}); a desktop such as GNOME or KDE starts one when you sign in"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::secret::Blobs;

    #[test]
    fn entries_are_found_by_the_apps_name_and_their_own() {
        let names = attributes("PhoneBackup/gdrive/anna@gmail.com");

        assert_eq!(names.get("application"), Some(&"phone-backup"));
        assert_eq!(
            names.get("target"),
            Some(&"PhoneBackup/gdrive/anna@gmail.com")
        );
    }

    /// Writes, reads and removes a real keyring entry. Needs a desktop session with an unlocked
    /// keyring, so it runs only when asked: `cargo test -- --ignored keyring`.
    #[test]
    #[ignore = "needs an unlocked desktop keyring"]
    fn the_keyring_keeps_and_removes_an_entry() {
        let name = format!("PhoneBackup/test/{}", std::process::id());

        Keyring.put(&name, &[b'x'; 3000]).unwrap();
        assert_eq!(Keyring.get(&name).unwrap().map(|v| v.len()), Some(3000));
        Keyring.remove(&name).unwrap();
        assert!(Keyring.get(&name).unwrap().is_none());
    }

    /// A sign-in longer than one entry of Credential Manager is still kept whole here, through
    /// the vault the app uses.
    #[test]
    #[ignore = "needs an unlocked desktop keyring"]
    fn the_keyring_keeps_a_long_sign_in_whole_through_the_vault() {
        let vault = crate::cloud::Vault::on_this_computer();
        let name = format!("test/long-{}", std::process::id());

        vault.save(&name, &"k".repeat(6000)).unwrap();
        assert_eq!(vault.read(&name).map(|s| s.len()), Some(6000));
        vault.delete(&name).unwrap();
        assert!(vault.read(&name).is_none());
    }
}
