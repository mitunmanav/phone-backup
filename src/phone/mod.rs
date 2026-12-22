//! The connected phone: finding adb, spotting devices, Wi-Fi pairing, updates and the helper app.

mod adb;
mod awake;
pub(crate) mod changed;
pub(crate) mod conn;
mod device;
mod devices;
pub(crate) mod helper;
pub(crate) mod link;
mod setup;
pub(crate) mod tar;
mod track;
mod wifi;
pub(crate) mod wire;

#[cfg(test)]
pub(crate) use adb::adb_started;
pub use adb::{
    LINE, STORAGES, adb, adb_installed, adb_path, batches, connected, each, forget_stalled,
    interrupted, logged, phone_id, run, sh_quote, shell, shell_each, step_lines, stop_server,
    storage_names,
};
pub(crate) use adb::{QUICK, logged_for};
pub use awake::{
    AWAKE_REFUSED, MAY_LOCK, awake_for_job, awake_left_on, awake_marked, awake_marks, charging,
    stay_awake,
};
pub use changed::{Changed, mark_of};
pub use device::{AdbDevice, Device, Each, Landed, Listed, Outgoing, Sent};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use devices::fuzz_devices;
pub(crate) use devices::is_phone;
pub use devices::is_wifi;
pub use devices::{TWO_MTP, add_iphones, detect, detect_in};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use helper::fuzz_helper;
pub use helper::{
    DUMPSYS as HELPER_DUMPSYS, HOLDS_MESSAGES_ROLE, Helper, INSTALLING as HELPER_INSTALLING,
    Notice, Put, SMS_APP, UNINSTALL as HELPER_UNINSTALL, carried_version as helper_version,
};
#[doc(hidden)]
pub use link::pull_listed_by_streams;
pub use setup::{check_update, explorer, get_adb, start_alone, windows_tool};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use tar::fuzz_tar;
pub use track::{Lookout, watch_phones};
pub use wifi::{QR_WAIT, qr_code, qr_pair, wifi, wifi_result};

/// What kind of device an ADB device is: TVs and watches also have USB debugging.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Form {
    #[default]
    Phone,
    Tv,
    Watch,
}

#[derive(Clone, PartialEq)]
pub enum Phone {
    Adb {
        serial: String,
        model: String,
        wifi: bool,
        /// The battery level, only when it is under 20% and the phone is not charging.
        battery: Option<u8>,
        /// The battery level whenever the phone gives it.
        level: Option<u8>,
        /// Whether a charger powers the phone; None when it does not say.
        charging: Option<bool>,
        form: Form,
    },
    /// Plugged in with USB debugging on, but "Allow" not tapped yet.
    Unauthorized,
    /// Plugged in by USB, but adb cannot talk to it: "offline".
    Stuck,
    /// Plugged in by USB with USB debugging on, but this user may not open it ("no permissions"):
    /// on Linux, the udev rule in packaging/linux is missing.
    NoPermission,
    Mtp {
        name: String,
    },
    /// No phone found, and Windows could not use some USB device: maybe this phone on a bad cable.
    UsbFailed,
    /// An iPhone, found through Apple's own service (see `crate::iphone`), or seen plugged in
    /// while that service is missing. `udid` is empty when the service could not be asked.
    Iphone {
        udid: String,
        name: String,
        state: IphoneState,
    },
}

/// How an iPhone plugged in stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IphoneState {
    /// Trusted and unlocked: ready to back up.
    Ready,
    /// It has not trusted this computer yet.
    NotTrusted,
    /// It is locked.
    Locked,
    /// Apple's service (the Apple Devices app or iTunes) is not on this computer.
    NoAppleService,
}

impl IphoneState {
    /// What the user does next, in words.
    pub fn said(self) -> &'static str {
        match self {
            IphoneState::Ready => "Ready to back up",
            IphoneState::NotTrusted => crate::iphone::NOT_TRUSTED,
            IphoneState::Locked => crate::iphone::IPHONE_LOCKED,
            IphoneState::NoAppleService => crate::iphone::NO_APPLE_SERVICE,
        }
    }
}
