//! A real iPhone, reached through Apple's own service on this computer (Apple Mobile Device
//! Service, installed with the Apple Devices app or iTunes; `usbmuxd` on Linux), with the
//! `idevice` crate: lockdown for its details, `mobilebackup2` for its Apple backup and `afc`
//! for its photos. The trust record is Apple's: made when the iPhone first trusted this
//! computer, kept by Apple's service, and read from it; this app makes none of its own.

use super::link::{Details, Iphone, Photo, Progress};
use super::sink::Sink;
use idevice::afc::AfcClient;
use idevice::afc::opcode::AfcFopenMode;
use idevice::lockdown::LockdownClient;
use idevice::mobilebackup2::MobileBackup2Client;
use idevice::provider::{IdeviceProvider, UsbmuxdProvider};
use idevice::usbmuxd::{Connection, UsbmuxdAddr};
use idevice::{IdeviceError, IdeviceService};
use plist::Value;
use std::cell::RefCell;
use std::future::Future;
use std::io::{self, Read};
use std::path::Path;
use std::sync::PoisonError;
use std::time::Duration;
use tokio::runtime::Runtime;

/// The name this app gives itself to the iPhone's services.
const LABEL: &str = "phone-backup";

/// Said when Apple's service is not on this computer or not running.
pub const NO_APPLE_SERVICE: &str = "To back up an iPhone, this PC needs Apple's free Apple Devices app (or iTunes), which brings the iPhone's driver. Install it from the Microsoft Store, open it once, then plug the iPhone in again.";

/// Said when the iPhone has not trusted this computer yet.
pub const NOT_TRUSTED: &str = "Unlock the iPhone. If it asks whether to trust this computer, tap Trust and type its passcode. If it does not ask, open the Apple Devices app once with the iPhone plugged in.";

/// Said when the iPhone is locked and will not answer until it is unlocked.
pub const IPHONE_LOCKED: &str = "Unlock the iPhone, then try again.";

/// How an iPhone plugged in stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// Ready to back up, with its name.
    Ready { udid: String, name: String },
    /// It has not trusted this computer yet.
    NotTrusted { udid: String },
    /// It is locked.
    Locked { udid: String },
}

fn runtime() -> Result<Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Cannot start the iPhone connection ({e})."))
}

/// What an error from the iPhone's services means for the user.
fn said(e: &IdeviceError) -> String {
    match e {
        IdeviceError::Socket(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            NO_APPLE_SERVICE.into()
        }
        IdeviceError::DeviceLocked | IdeviceError::SessionInactive => IPHONE_LOCKED.into(),
        IdeviceError::InvalidHostID | IdeviceError::NotFound => NOT_TRUSTED.into(),
        IdeviceError::DeviceNotFound | IdeviceError::NoEstablishedConnection => {
            "The iPhone is no longer connected. Plug it in again and unlock it.".into()
        }
        IdeviceError::CanceledByUser => {
            "The iPhone said no. Try again and allow it on the iPhone.".into()
        }
        other => format!(
            "The iPhone did not answer as expected ({other}). Unplug it, plug it in again, unlock it and try again."
        ),
    }
}

/// The iPhones Apple's service sees plugged in by USB, and how each stands. Err when Apple's
/// service is not on this computer: [`NO_APPLE_SERVICE`].
pub fn find_iphones() -> Result<Vec<Found>, String> {
    let rt = runtime()?;
    rt.block_on(async {
        let addr = UsbmuxdAddr::default();
        let mut mux = addr
            .connect(0)
            .await
            .map_err(|_| NO_APPLE_SERVICE.to_string())?;
        let devices = mux.get_devices().await.map_err(|e| said(&e))?;
        let mut found = Vec::new();
        for d in devices
            .into_iter()
            .filter(|d| d.connection_type == Connection::Usb)
        {
            let provider = d.to_provider(addr.clone(), LABEL);
            let udid = d.udid.clone();
            let Ok(pairing) = provider.get_pairing_file().await else {
                found.push(Found::NotTrusted { udid });
                continue;
            };
            let name = async {
                let mut lockdown = LockdownClient::connect(&provider).await?;
                lockdown.start_session(&pairing).await?;
                lockdown.get_value(Some("DeviceName"), None).await
            }
            .await;
            found.push(match name {
                Ok(v) => Found::Ready {
                    udid,
                    name: v.as_string().unwrap_or("iPhone").to_string(),
                },
                Err(IdeviceError::InvalidHostID) => Found::NotTrusted { udid },
                Err(_) => Found::Locked { udid },
            });
        }
        Ok(found)
    })
}

/// An iPhone plugged in, opened by its UDID.
pub struct UsbIphone {
    rt: Runtime,
    provider: UsbmuxdProvider,
    /// The photo connection, kept between photos; None until the first, or after one failed.
    afc: RefCell<Option<AfcClient>>,
}

impl UsbIphone {
    /// Opens the iPhone with this UDID through Apple's service.
    pub fn open(udid: &str) -> Result<UsbIphone, String> {
        let rt = runtime()?;
        let provider = rt.block_on(async {
            let addr = UsbmuxdAddr::default();
            let mut mux = addr
                .connect(0)
                .await
                .map_err(|_| NO_APPLE_SERVICE.to_string())?;
            let device = mux.get_device(udid).await.map_err(|e| said(&e))?;
            Ok::<_, String>(device.to_provider(addr, LABEL))
        })?;
        Ok(UsbIphone {
            rt,
            provider,
            afc: RefCell::new(None),
        })
    }

    fn run<T>(&self, f: impl Future<Output = Result<T, IdeviceError>>) -> Result<T, String> {
        self.rt.block_on(f).map_err(|e| said(&e))
    }

    fn afc(&self) -> Result<AfcClient, String> {
        if let Some(client) = self.afc.borrow_mut().take() {
            return Ok(client);
        }
        self.run(AfcClient::connect(&self.provider))
    }
}

fn text(v: Result<Value, IdeviceError>) -> String {
    v.ok()
        .and_then(|v| v.as_string().map(str::to_string))
        .unwrap_or_default()
}

impl Iphone for UsbIphone {
    fn details(&self) -> Result<Details, String> {
        self.run(async {
            let mut lockdown = LockdownClient::connect(&self.provider).await?;
            let pairing = self.provider.get_pairing_file().await?;
            lockdown.start_session(&pairing).await?;
            let udid = text(lockdown.get_value(Some("UniqueDeviceID"), None).await);
            let name = text(lockdown.get_value(Some("DeviceName"), None).await);
            let model = text(lockdown.get_value(Some("ProductType"), None).await);
            let ios = text(lockdown.get_value(Some("ProductVersion"), None).await);
            let encrypts = lockdown
                .get_value(Some("WillEncrypt"), Some("com.apple.mobile.backup"))
                .await
                .ok()
                .and_then(|v| v.as_boolean())
                .unwrap_or(false);
            Ok(Details {
                udid,
                name,
                model,
                ios,
                encrypts,
            })
        })
    }

    fn apple_backup(
        &self,
        apple_root: &Path,
        progress: &dyn Fn(Progress) -> bool,
    ) -> Result<(), String> {
        let sink = Sink::new(apple_root);
        let shared = sink.progress();
        let done = self.rt.block_on(async {
            let mut client = match MobileBackup2Client::connect(&self.provider).await {
                Ok(c) => c,
                Err(e) => return Some(Err(e)),
            };
            let backup = client.backup_from_path(apple_root, None, None, &sink);
            let watch = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let now = *shared.lock().unwrap_or_else(PoisonError::into_inner);
                    let keep_on = progress(Progress {
                        percent: now.overall_progress,
                        bytes: now.session_bytes_done,
                    });
                    if !keep_on {
                        return;
                    }
                }
            };
            futures_util::pin_mut!(backup);
            futures_util::pin_mut!(watch);
            match futures_util::future::select(backup, watch).await {
                futures_util::future::Either::Left((ended, _)) => Some(ended.map(|_| ())),
                // Stopped: dropping the backup closes the connection, and the iPhone ends it.
                futures_util::future::Either::Right(_) => None,
            }
        });
        if let Some(why) = sink.failure() {
            return Err(format!(
                "A file of the iPhone's backup could not be saved on this PC ({why}). Free up space, then back up again."
            ));
        }
        match done {
            None => Err(crate::job::JobError::Stopped.into()),
            Some(Ok(())) => Ok(()),
            Some(Err(e)) => Err(said(&e)),
        }
    }

    fn set_backup_password(&self, apple_root: &Path, password: &str) -> Result<(), String> {
        let sink = Sink::new(apple_root);
        self.run(async {
            let mut client = MobileBackup2Client::connect(&self.provider).await?;
            client
                .change_password_from_path(apple_root, None, Some(password), &sink)
                .await
        })
    }

    fn camera_roll(&self) -> Result<Vec<Photo>, String> {
        let mut client = self.afc()?;
        let found = self.rt.block_on(async {
            let mut photos = Vec::new();
            let mut folders = vec![String::new()];
            while let Some(folder) = folders.pop() {
                let at = format!("/DCIM/{folder}");
                let names = client.list_dir(at.trim_end_matches('/')).await?;
                for name in names.into_iter().filter(|n| n != "." && n != "..") {
                    let rel = if folder.is_empty() {
                        name.clone()
                    } else {
                        format!("{folder}/{name}")
                    };
                    let info = client.get_file_info(format!("/DCIM/{rel}")).await?;
                    if info.st_ifmt == "S_IFDIR" {
                        folders.push(rel);
                    } else if info.st_ifmt == "S_IFREG" {
                        photos.push(Photo {
                            path: rel,
                            size: info.size as u64,
                        });
                    }
                }
            }
            photos.sort_by(|a, b| a.path.cmp(&b.path));
            Ok::<_, IdeviceError>(photos)
        });
        *self.afc.borrow_mut() = Some(client);
        found.map_err(|e| said(&e))
    }

    fn open_photo<'a>(&'a self, path: &str) -> Result<Box<dyn Read + 'a>, String> {
        let client = self.afc()?;
        let fd = self.run(client.open_owned(format!("/DCIM/{path}"), AfcFopenMode::RdOnly))?;
        Ok(Box::new(PhotoReader {
            iphone: self,
            fd: Some(fd),
        }))
    }
}

/// Reads one photo from the iPhone, a piece at a time; gives the connection back when done.
struct PhotoReader<'a> {
    iphone: &'a UsbIphone,
    fd: Option<idevice::afc::file::OwnedFileDescriptor>,
}

impl Read for PhotoReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(fd) = self.fd.as_mut() else {
            return Ok(0);
        };
        let want = buf.len().min(1 << 20);
        let got = self
            .iphone
            .rt
            .block_on(fd.read_n(want))
            .map_err(|e| io::Error::other(said(&e)))?;
        let n = got.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), got.get(..n)) {
            to.copy_from_slice(from);
        }
        Ok(n)
    }
}

impl Drop for PhotoReader<'_> {
    fn drop(&mut self) {
        if let Some(fd) = self.fd.take()
            && let Ok(client) = self.iphone.rt.block_on(fd.close())
        {
            *self.iphone.afc.borrow_mut() = Some(client);
        }
    }
}
