//! Keeps the phone list up to date by waiting for news instead of asking every 2 seconds. The
//! adb server tells of each change to its list of devices (`host:track-devices`, on the
//! connection `wire` speaks), and Windows tells when a device comes, starts or goes
//! (`CM_Register_Notification`), as Linux does through nusb; the list is looked at again only
//! then. While the adb server
//! cannot be followed, the list is asked for every 2 seconds as before, adb.exe taking over
//! (which starts the server again) the way every other command falls back.

use crate::phone::adb::{adb_installed, server_ended};
use crate::phone::link::Link;
use crate::phone::wire::next_list;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Why the watcher looks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nudge {
    /// The adb server's list changed, a device came or went, a job let go of the phone, or adb
    /// was installed.
    Look,
    /// The connection following the adb server ended.
    Lost,
}

/// How often the list is asked for while there is no news to wait for: as often as before.
const ASK_EVERY: Duration = Duration::from_secs(2);

/// The least time between two starts of following the adb server's list.
const FOLLOW_EVERY: Duration = Duration::from_secs(1);

/// How often a listed phone's battery is read again, as `devices::phone_state` keeps it.
const BATTERY_EVERY: Duration = Duration::from_secs(20);

/// What the window holds of the phone watcher: it says when a job is using the phone (the
/// watcher does not look meanwhile) and when to look again.
#[derive(Clone)]
pub struct Lookout {
    tx: Sender<Nudge>,
    /// Taken by [`watch_phones`].
    rx: Arc<Mutex<Option<Receiver<Nudge>>>>,
    busy: Arc<AtomicBool>,
    /// Asked to answer how adb is in any case, also when nothing changed.
    ask_adb: Arc<AtomicBool>,
}

impl Default for Lookout {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Lookout {
            tx,
            rx: Arc::new(Mutex::new(Some(rx))),
            busy: Arc::default(),
            ask_adb: Arc::default(),
        }
    }
}

impl Lookout {
    /// True while a job is using the phone.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    /// Says whether a job is using the phone. When one stops using it, the list is looked at
    /// again: what changed meanwhile was not looked at.
    pub fn set_busy(&self, busy: bool) {
        if self.busy.swap(busy, Ordering::Relaxed) && !busy {
            self.look_again();
        }
    }

    /// Looks at the list again now, as after adb was installed.
    pub fn look_again(&self) {
        let _ = self.tx.send(Nudge::Look);
    }

    /// Looks now and asks the watcher to answer how adb is in any case, also when nothing changed.
    pub fn ask_adb(&self) {
        self.ask_adb.store(true, Ordering::Relaxed);
        self.look_again();
    }

    /// Takes whether the window asked for an adb answer in any case.
    pub fn take_ask_adb(&self) -> bool {
        self.ask_adb.swap(false, Ordering::Relaxed)
    }
}

/// Watches for phones on a thread of its own. `look` is called with a way to get adb's list
/// of devices each time something may have changed, and says whether to look again in a while
/// with no news (to read a battery again), or None once the window no longer listens.
pub fn watch_phones(
    lookout: &Lookout,
    look: impl FnMut(&dyn Fn() -> Option<String>) -> Option<bool> + Send + 'static,
) {
    let Some(nudges) = lookout.rx.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let tx = lookout.tx.clone();
    let device_news = on_device_change(tx.clone());
    std::thread::spawn(move || {
        let link = Link::local();
        // While the server cannot be followed, adb.exe is asked every 2 seconds, which starts
        // the server again. With no adb.exe nothing can start one, so only a device coming or
        // going brings a look, unless Windows gives no such news.
        let ask_every = move || adb_installed() || !device_news;
        watch(&link, &tx, &nudges, ask_every, &std::thread::sleep, look);
    });
}

/// The watcher's loop, until `look` says the window is gone or the app ended the adb server.
/// `ask_every` says whether to ask for the list every [`ASK_EVERY`] while the server cannot be
/// followed. `pause` waits, between starts of following that came too fast.
fn watch(
    link: &Link,
    tx: &Sender<Nudge>,
    nudges: &Receiver<Nudge>,
    ask_every: impl Fn() -> bool,
    pause: &dyn Fn(Duration),
    mut look: impl FnMut(&dyn Fn() -> Option<String>) -> Option<bool>,
) {
    let mut following = false;
    let mut followed: Option<Instant> = None;
    loop {
        if server_ended() {
            return;
        }
        if !following {
            // A server that drops the connection as soon as it is followed is not followed again
            // at once: that would ask for the list as fast as this computer can.
            if let Some(wait) = followed.and_then(|at| FOLLOW_EVERY.checked_sub(at.elapsed())) {
                pause(wait);
            }
            followed = Some(Instant::now());
            following = follow(link, tx.clone());
        }
        let Some(battery) = look(&|| link.devices()) else {
            return;
        };
        let wait = if !following && ask_every() {
            Some(ASK_EVERY)
        } else {
            battery.then_some(BATTERY_EVERY)
        };
        let first = match wait {
            Some(wait) => match nudges.recv_timeout(wait) {
                Ok(nudge) => Some(nudge),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match nudges.recv() {
                Ok(nudge) => Some(nudge),
                Err(_) => return,
            },
        };
        // Plugging a phone in brings several pieces of news at once: one look covers them.
        for nudge in first.into_iter().chain(nudges.try_iter()) {
            if nudge == Nudge::Lost {
                following = false;
            }
        }
    }
}

/// Starts following the adb server's list of devices: each change, and the end of the
/// connection, is sent on `tx`. False when the server cannot be followed.
fn follow(link: &Link, tx: Sender<Nudge>) -> bool {
    let Some(mut socket) = link.follow() else {
        return false;
    };
    std::thread::spawn(move || {
        while next_list(&mut socket).is_ok() {
            if tx.send(Nudge::Look).is_err() {
                return;
            }
        }
        let _ = tx.send(Nudge::Lost);
    });
    true
}

/// Asks Windows to tell, on `tx`, each time a device is added, started or removed, for as long
/// as the app runs. False when it would not: then the list is asked for every [`ASK_EVERY`].
#[cfg(windows)]
fn on_device_change(tx: Sender<Nudge>) -> bool {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
        CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES, CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE,
        CM_Register_Notification, CR_SUCCESS, HCMNOTIFICATION,
    };

    /// Called by Windows on a thread of its own.
    unsafe extern "system" fn changed(
        _: HCMNOTIFICATION,
        context: *const std::ffi::c_void,
        _: CM_NOTIFY_ACTION,
        _: *const CM_NOTIFY_EVENT_DATA,
        _: u32,
    ) -> u32 {
        // SAFETY: `context` is the sender leaked below, never freed.
        let tx = unsafe { &*context.cast::<Sender<Nudge>>() };
        let _ = tx.send(Nudge::Look);
        0
    }

    let filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        Flags: CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE,
        ..Default::default()
    };
    // Kept for as long as the app runs, as the registration is.
    let context: &'static Sender<Nudge> = Box::leak(Box::new(tx));
    let mut handle: HCMNOTIFICATION = std::ptr::null_mut();
    // SAFETY: `filter` is filled in as the call asks and outlives it; `context` lives for ever;
    // `changed` has the callback's signature and only reads `context`.
    let done = unsafe {
        CM_Register_Notification(
            &filter,
            std::ptr::from_ref(context).cast(),
            Some(changed),
            &mut handle,
        )
    };
    done == CR_SUCCESS
}

/// Asks Linux, through nusb, to tell on `tx` each time a USB device comes or goes, for as long
/// as the app runs. False when it would not: then the list is asked for every [`ASK_EVERY`].
#[cfg(target_os = "linux")]
fn on_device_change(tx: Sender<Nudge>) -> bool {
    use futures_util::StreamExt;
    let Ok(mut news) = nusb::watch_devices() else {
        return false;
    };
    std::thread::spawn(move || {
        futures_executor::block_on(async {
            while news.next().await.is_some() {
                if tx.send(Nudge::Look).is_err() {
                    return;
                }
            }
        });
    });
    true
}

#[cfg(not(any(windows, target_os = "linux")))]
fn on_device_change(_: Sender<Nudge>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::link::FakeExe;
    use crate::phone::wire::fake::{FakeServer, Fault, listed};
    use std::sync::atomic::AtomicUsize;

    /// A watcher of `fake`, with an adb.exe that lists one phone of its own and counts its
    /// starts. Each list it looks at comes on the receiver.
    fn watching(fake: &FakeServer) -> (Receiver<Option<String>>, Arc<AtomicUsize>) {
        let (seen, starts, _) = watching_paused(fake);
        (seen, starts)
    }

    /// [`watching`], with each pause the watcher asks for coming on the third receiver.
    fn watching_paused(
        fake: &FakeServer,
    ) -> (
        Receiver<Option<String>>,
        Arc<AtomicUsize>,
        Receiver<Duration>,
    ) {
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = starts.clone();
        let exe: Arc<FakeExe> = Arc::new(move |args: &[String]| {
            assert_eq!(args, ["devices", "-l"]);
            counted.fetch_add(1, Ordering::Relaxed);
            b"List of devices attached\nfrom-exe device model:Exe\n".to_vec()
        });
        let link = Link::faked(fake.server(), exe);
        let (seen_tx, seen) = mpsc::channel();
        let (paused_tx, paused) = mpsc::channel();
        std::thread::spawn(move || {
            let (tx, nudges) = mpsc::channel();
            watch(
                &link,
                &tx,
                &nudges,
                || false,
                &|wait| {
                    let _ = paused_tx.send(wait);
                },
                |list: &dyn Fn() -> Option<String>| seen_tx.send(list()).ok().map(|_| false),
            );
        });
        (seen, starts, paused)
    }

    #[test]
    fn the_list_is_looked_at_once_and_again_only_when_the_server_says_it_changed() {
        let fake = FakeServer::start(&[], true);
        let (seen, starts) = watching(&fake);

        assert_eq!(seen.recv().unwrap(), Some(listed()));
        fake.list_changed();
        assert_eq!(seen.recv().unwrap(), Some(listed()));

        // One connection follows the list, and one asked for it each time: no other asking.
        assert_eq!(fake.connections.load(Ordering::Relaxed), 3);
        assert_eq!(starts.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_dropped_connection_is_followed_again_the_direct_way() {
        let fake = FakeServer::start(&[], true);
        let (seen, starts) = watching(&fake);
        assert_eq!(seen.recv().unwrap(), Some(listed()));

        fake.drop_followers();
        assert_eq!(seen.recv().unwrap(), Some(listed()));
        fake.list_changed();
        assert_eq!(seen.recv().unwrap(), Some(listed()));

        assert_eq!(starts.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn when_the_server_stops_answering_adb_exe_gives_the_list() {
        let fake = FakeServer::start(&[], true);
        let (seen, starts) = watching(&fake);
        assert_eq!(seen.recv().unwrap(), Some(listed()));

        fake.fail_with(Fault::Hangs);
        fake.drop_followers();

        let from_exe = seen.recv().unwrap().unwrap();
        assert!(from_exe.contains("from-exe device"), "{from_exe}");
        assert_eq!(starts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_server_that_drops_the_list_at_once_is_followed_again_after_a_second() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::FollowEnds);
        let (seen, _, paused) = watching_paused(&fake);
        assert_eq!(seen.recv().unwrap(), Some(listed()));

        // Not following at once again, with no pause: that would ask as fast as it can.
        let wait = paused.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(wait > Duration::from_millis(500), "{wait:?}");
        assert!(wait <= Duration::from_secs(1), "{wait:?}");
    }

    #[test]
    fn a_job_that_lets_go_of_the_phone_brings_a_look() {
        let lookout = Lookout::default();
        let nudges = lookout.rx.lock().unwrap().take().unwrap();

        lookout.set_busy(true);
        lookout.set_busy(true);
        assert!(lookout.is_busy());
        assert!(nudges.try_recv().is_err());
        lookout.set_busy(false);
        assert_eq!(nudges.try_recv(), Ok(Nudge::Look));
        lookout.set_busy(false);
        assert!(nudges.try_recv().is_err());
    }
}
