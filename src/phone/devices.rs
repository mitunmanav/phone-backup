//! Spotting connected phones and reading their state, form and battery.

use crate::phone::adb::{MAX_QUICK_OUTPUT, QUICK, listed_id, logged_for};
use crate::phone::link::{Line, Link};
use crate::phone::setup::windows_tool;
use crate::phone::{Form, Phone};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

/// Phones on ADB and phones in "File transfer" (MTP) mode.
pub fn detect() -> Vec<Phone> {
    detect_in(Link::local().devices())
}

/// [`detect`] with the list of devices adb gave (`adb devices -l`), None when it gave none.
pub fn detect_in(list: Option<String>) -> Vec<Phone> {
    let mut phones = list.map(|o| parse_adb_devices(&o)).unwrap_or_default();
    drop_wifi_twins(&mut phones, twin_id);
    for p in &mut phones {
        if let Phone::Adb {
            serial,
            battery,
            level,
            charging,
            form,
            ..
        } = p
        {
            let out = phone_state(serial);
            *battery = low_battery(&out);
            *level = battery_level(&out);
            *charging = on_charger(&out);
            *form = form_in(&out);
        }
    }
    let listed = mtp_rs::mtp::MtpDevice::list_devices().unwrap_or_default();
    let apple_seen = listed.iter().any(|d| d.vendor_id == APPLE);
    let mtp = listed
        .into_iter()
        .filter(|d| is_phone(d.vendor_id))
        .map(|d| Mtp {
            serial: d.serial_number,
            name: d
                .product
                .or(d.manufacturer)
                .unwrap_or_else(|| "Phone".into()),
        })
        .collect();
    let mut phones = with_mtp(phones, mtp);
    add_iphones(&mut phones, apple_seen, crate::iphone::find_iphones);
    if phones.is_empty() && usb_problem() {
        vec![Phone::UsbFailed]
    } else {
        phones
    }
}

/// Apple's USB maker number: an iPhone shows up with it, and is backed up through `crate::iphone`,
/// never as a phone in File transfer mode.
const APPLE: u16 = 0x05ac;

/// Adds the iPhones that `find` (Apple's service) sees to `phones`. When the service is not on
/// this computer, an iPhone seen plugged in (`apple_seen`) is still listed, so the user is told
/// what to install.
pub fn add_iphones(
    phones: &mut Vec<Phone>,
    apple_seen: bool,
    find: impl FnOnce() -> Result<Vec<crate::iphone::Found>, String>,
) {
    use crate::iphone::Found;
    use crate::phone::IphoneState;
    match find() {
        Ok(found) => phones.extend(found.into_iter().map(|f| match f {
            Found::Ready { udid, name } => Phone::Iphone {
                udid,
                name,
                state: IphoneState::Ready,
            },
            Found::NotTrusted { udid } => Phone::Iphone {
                udid,
                name: "iPhone".into(),
                state: IphoneState::NotTrusted,
            },
            Found::Locked { udid } => Phone::Iphone {
                udid,
                name: "iPhone".into(),
                state: IphoneState::Locked,
            },
        })),
        Err(_) if apple_seen => phones.push(Phone::Iphone {
            udid: String::new(),
            name: "iPhone".into(),
            state: IphoneState::NoAppleService,
        }),
        Err(_) => {}
    }
}

/// A phone in File transfer mode, as Windows lists it.
struct Mtp {
    serial: Option<String>,
    name: String,
}

/// The ADB devices with the phones in File transfer mode added. A device that cannot be used on
/// ADB (not allowed yet, a TV, a watch) never hides a phone in File transfer mode; only a phone
/// already listed on ADB by USB with the same serial is left out, as it is the same phone. A
/// stuck ADB device is said only when nothing else is there: it may be in File transfer mode. One
/// Linux gives this user no USB access to is also said beside phones in File transfer mode
/// alone: it is most likely that phone, with USB debugging already on, so turning it on is no
/// help. No access is said before stuck.
fn with_mtp(mut phones: Vec<Phone>, mtp: Vec<Mtp>) -> Vec<Phone> {
    let stuck = phones.contains(&Phone::Stuck);
    let refused = phones.contains(&Phone::NoPermission);
    phones.retain(|p| p != &Phone::Stuck && p != &Phone::NoPermission);
    let on_adb: std::collections::HashSet<&str> = phones
        .iter()
        .filter_map(|p| match p {
            Phone::Adb {
                serial,
                wifi: false,
                ..
            } => Some(serial.as_str()),
            _ => None,
        })
        .collect();
    let mtp: Vec<Phone> = mtp
        .into_iter()
        .filter(|m| !m.serial.as_deref().is_some_and(|s| on_adb.contains(s)))
        .map(|m| Phone::Mtp { name: m.name })
        .collect();
    phones.extend(mtp);
    let file_transfer_only = phones.iter().all(|p| matches!(p, Phone::Mtp { .. }));
    if refused && (phones.is_empty() || cfg!(target_os = "linux") && file_transfer_only) {
        phones.push(Phone::NoPermission);
    } else if phones.is_empty() && stuck {
        phones.push(Phone::Stuck);
    }
    phones
}

/// What tells two phones apart in the list: the serial number (`listed_id`) and Android's ID for
/// the phone, as cheap phones can share a serial number. Kept for a minute, as `listed_id` is.
fn twin_id(serial: &str) -> String {
    static IDS: Mutex<BTreeMap<String, Kept<String>>> = Mutex::new(BTreeMap::new());
    kept(&IDS, &serial.to_string(), 60, || {
        let android = Link::local()
            .quick(
                serial,
                Line::Shell("settings get secure android_id"),
                QUICK,
                MAX_QUICK_OUTPUT,
            )
            .ok();
        let android = android.as_deref().map(String::from_utf8_lossy);
        twin_key(&listed_id(serial), android.as_deref())
    })
}

/// [`twin_id`] from the phone's serial number and what it said of its Android ID (None: nothing).
fn twin_key(serial_number: &str, android_id: Option<&str>) -> String {
    format!("{serial_number} {}", android_id.map_or("", str::trim))
}

/// One phone on both USB and Wi-Fi is listed twice: keeps the faster USB entry. Two phones that
/// give the same `id` on the same kind of link are two phones, as cheap ones can share a serial.
fn drop_wifi_twins(phones: &mut Vec<Phone>, id: impl Fn(&str) -> String) {
    // Asking a phone its id takes a moment; only a Wi-Fi entry can be a twin.
    if !phones
        .iter()
        .any(|p| matches!(p, Phone::Adb { wifi: true, .. }))
    {
        return;
    }
    let on_usb: std::collections::HashSet<String> = phones
        .iter()
        .filter_map(|p| match p {
            Phone::Adb {
                serial,
                wifi: false,
                ..
            } => Some(id(serial)),
            _ => None,
        })
        .collect();
    if on_usb.is_empty() {
        return;
    }
    phones.retain(|p| match p {
        Phone::Adb {
            serial, wifi: true, ..
        } => !on_usb.contains(&id(serial)),
        _ => true,
    });
}

/// Said when more than one phone is in File transfer mode: the list cannot tell which is which,
/// so the app never guesses one.
pub const TWO_MTP: &str = "Two phones are in File transfer mode. Unplug one, or turn on USB debugging on it, then press Try again.";

/// Answers that change slowly, kept for a while so the phone list, which may look several times
/// in a row as a phone is plugged in, does not start a program on the phone or computer each time.
pub(crate) struct Kept<T> {
    at: Instant,
    value: T,
}

pub(crate) fn kept<K: Ord + Clone, T: Clone>(
    store: &Mutex<BTreeMap<K, Kept<T>>>,
    key: &K,
    for_secs: u64,
    fetch: impl FnOnce() -> T,
) -> T {
    if let Some(k) = store.lock().unwrap_or_else(|e| e.into_inner()).get(key)
        && k.at.elapsed().as_secs() < for_secs
    {
        return k.value.clone();
    }
    let value = fetch();
    let at = Instant::now();
    store.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key.clone(),
        Kept {
            at,
            value: value.clone(),
        },
    );
    value
}

/// The battery and the kind of device, as `dumpsys battery` and getprop print them. Read again
/// every 20 seconds: the battery warning does not need to be quicker than that.
fn phone_state(serial: &str) -> String {
    static STATE: Mutex<BTreeMap<String, Kept<String>>> = Mutex::new(BTreeMap::new());
    kept(&STATE, &serial.to_string(), 20, || {
        // Not stoppable like `shell`, for the same reason as phone_id.
        let out = Link::local()
            .quick(
                serial,
                Line::Shell("dumpsys battery; echo __pb_form=$(getprop ro.build.characteristics)"),
                QUICK,
                MAX_QUICK_OUTPUT,
            )
            .unwrap_or_default();
        String::from_utf8_lossy(&out).into_owned()
    })
}

/// Whether Windows could not use some USB device, asked every 10 seconds at most: pnputil is
/// slow to start, and it only matters while no phone shows up at all.
fn usb_problem() -> bool {
    usb_problem_from(|| {
        logged_for(
            windows_tool("pnputil.exe").args(["/enum-devices", "/connected", "/problem"]),
            QUICK,
        )
        .map(|o| o.stdout)
        .unwrap_or_default()
    })
}

/// `usb_problem`, with pnputil's list of devices with a problem from `pnputil`. Only Windows has
/// pnputil: elsewhere nothing is started, and the answer is no.
fn usb_problem_from(pnputil: impl FnOnce() -> Vec<u8>) -> bool {
    if !cfg!(windows) {
        return false;
    }
    static SEEN: Mutex<BTreeMap<(), Kept<bool>>> = Mutex::new(BTreeMap::new());
    kept(&SEEN, &(), 10, || {
        usb_failed(&String::from_utf8_lossy(&pnputil()))
    })
}

/// In pnputil's list of devices with a problem: a USB device Windows could not read (it gets a
/// made-up maker number of 0000), or one whose file transfer driver would not start (class WPD).
/// Only these values stay the same in every Windows language; the labels beside them do not.
fn usb_failed(pnputil: &str) -> bool {
    pnputil.replace('\r', "").split("\n\n").any(|device| {
        device.contains(r"USB\VID_0000&PID_")
            || device.contains(r"USB\VID_") && device.lines().any(|l| l.ends_with(" WPD"))
    })
}

/// USB makers of cameras and watches, which speak the same file protocol as phones.
// shortcut: a list of makers that sell no Android phones; add one when its device shows up as a phone.
const NOT_PHONES: [u16; 9] = [
    APPLE,  // iPhones and iPads: backed up through Apple's own service (src/iphone)
    0x04a9, // Canon
    0x04b0, // Nikon
    0x04cb, // Fujifilm
    0x054c, // Sony cameras (Xperia phones use 0x0fce)
    0x07b4, // Olympus, OM System
    0x091e, // Garmin
    0x25fb, // Pentax, Ricoh
    0x2672, // GoPro
];

/// True for a USB maker that may make phones; cameras and watches speak the same file protocol.
pub(crate) fn is_phone(vendor: u16) -> bool {
    !NOT_PHONES.contains(&vendor)
}

/// True for an adb serial of a phone on Wi-Fi: an address and port, or a name found on the
/// network. It can change from one connection to the next.
pub fn is_wifi(serial: &str) -> bool {
    serial.contains(':') || serial.contains("._adb-tls-connect")
}

/// The phones in what `adb devices -l` printed. Lines from adb itself, such as its heading and
/// "* daemon started successfully", are not phones.
fn parse_adb_devices(text: &str) -> Vec<Phone> {
    let mut phones = Vec::new();
    for line in text.lines() {
        if line.starts_with('*') || line.starts_with("List of devices") {
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(serial), Some(state)) = (words.next(), words.next()) else {
            continue;
        };
        match state {
            "device" => {
                let model = words
                    .find_map(|w| w.strip_prefix("model:"))
                    .unwrap_or(serial)
                    .replace('_', " ");
                let wifi = is_wifi(serial);
                phones.push(Phone::Adb {
                    serial: serial.into(),
                    model,
                    wifi,
                    battery: None,
                    level: None,
                    charging: None,
                    form: Form::Phone,
                });
            }
            // "authorizing" is the moment the Allow prompt is on screen.
            "unauthorized" | "authorizing" => phones.push(Phone::Unauthorized),
            // A Wi-Fi phone that left the network stays offline in the list for a while.
            "offline" if !is_wifi(serial) => phones.push(Phone::Stuck),
            // "no permissions", the first word of it.
            "no" if !is_wifi(serial) => phones.push(Phone::NoPermission),
            _ => {}
        }
    }
    phones
}

/// For the fuzz targets in fuzz/: reads any text as adb's list of phones.
#[cfg(feature = "fuzzing")]
pub fn fuzz_devices(text: &str) {
    let _ = parse_adb_devices(text);
}

/// The form in `phone_state`'s answer, from its marked line; a phone when that line is missing.
fn form_in(state: &str) -> Form {
    state
        .lines()
        .find_map(|l| l.strip_prefix("__pb_form="))
        .map_or(Form::Phone, device_form)
}

/// TV or watch from `ro.build.characteristics` (such as "nosdcard,watch"); anything else is a phone.
fn device_form(characteristics: &str) -> Form {
    let tags: Vec<&str> = characteristics.trim().split(',').collect();
    if tags.contains(&"tv") {
        Form::Tv
    } else if tags.contains(&"watch") {
        Form::Watch
    } else {
        Form::Phone
    }
}

/// The level from `dumpsys battery`.
fn battery_level(dumpsys: &str) -> Option<u8> {
    dumpsys
        .lines()
        .find_map(|l| l.trim().strip_prefix("level: ")?.parse().ok())
}

/// Whether a charger (AC, USB, wireless, dock) powers the phone, from `dumpsys battery`; None
/// when it names no charger.
pub(crate) fn on_charger(dumpsys: &str) -> Option<bool> {
    let mut said = None;
    for line in dumpsys.lines().map(str::trim) {
        if line.ends_with("powered: true") {
            return Some(true);
        }
        if line.ends_with("powered: false") {
            said = Some(false);
        }
    }
    said
}

/// The level from `dumpsys battery` when it is under 20% and no charger (AC, USB, wireless,
/// dock) is powering the phone.
fn low_battery(dumpsys: &str) -> Option<u8> {
    let mut level = None;
    for line in dumpsys.lines().map(str::trim) {
        if line.ends_with("powered: true") {
            return None;
        }
        if let Some(l) = line.strip_prefix("level: ") {
            level = l.parse().ok();
        }
    }
    level.filter(|l| *l < 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iphones_apples_service_sees_are_listed_with_their_state() {
        use crate::iphone::Found;
        use crate::phone::IphoneState;
        let mut phones = Vec::new();

        add_iphones(&mut phones, true, || {
            Ok(vec![
                Found::Ready {
                    udid: "A".into(),
                    name: "Asha's iPhone".into(),
                },
                Found::Locked { udid: "B".into() },
            ])
        });

        assert!(
            phones
                == [
                    Phone::Iphone {
                        udid: "A".into(),
                        name: "Asha's iPhone".into(),
                        state: IphoneState::Ready
                    },
                    Phone::Iphone {
                        udid: "B".into(),
                        name: "iPhone".into(),
                        state: IphoneState::Locked
                    }
                ]
        );
    }

    #[test]
    fn an_iphone_plugged_in_without_apples_service_asks_for_it() {
        use crate::phone::IphoneState;
        let (mut seen, mut none) = (Vec::new(), Vec::new());

        add_iphones(&mut seen, true, || Err("no service".into()));
        add_iphones(&mut none, false, || Err("no service".into()));

        assert!(matches!(
            seen.as_slice(),
            [Phone::Iphone {
                state: IphoneState::NoAppleService,
                ..
            }]
        ));
        assert!(none.is_empty(), "no iPhone plugged in, nothing to say");
    }

    #[test]
    fn parses_adb_devices() {
        let text = "List of devices attached\n\
            emulator-5554  device product:sdk model:Pixel_8 device:emu transport_id:1\n\
            adb-R58M-x._adb-tls-connect._tcp device product:p model:SM_G991B transport_id:2\n\
            R58M  unauthorized usb:1-1 transport_id:3\n\
            ZX1  offline\n\
            ZX2  authorizing transport_id:4\n";
        let phones = parse_adb_devices(text);
        assert!(
            phones[0]
                == Phone::Adb {
                    serial: "emulator-5554".into(),
                    model: "Pixel 8".into(),
                    wifi: false,
                    battery: None,
                    level: None,
                    charging: None,
                    form: Form::Phone,
                }
        );
        assert!(matches!(&phones[1], Phone::Adb { wifi: true, model, .. } if model == "SM G991B"));
        assert!(phones[2] == Phone::Unauthorized);
        assert!(phones[3] == Phone::Stuck);
        assert!(phones[4] == Phone::Unauthorized);
        assert_eq!(phones.len(), 5);
    }

    #[test]
    fn reads_the_device_list_with_windows_line_ends_and_adb_starting() {
        let text = "* daemon not running; starting now at tcp:5037\r\n\
            * daemon started successfully\r\n\
            List of devices attached\r\n\
            R58M  device usb:1-1 model:SM_A515F transport_id:1\r\n\r\n";
        let phones = parse_adb_devices(text);
        assert_eq!(phones.len(), 1);
        assert!(
            matches!(&phones[0], Phone::Adb { serial, model, wifi: false, .. }
            if serial == "R58M" && model == "SM A515F")
        );
    }

    #[test]
    fn a_phone_adb_has_no_permission_for_is_listed_as_such() {
        let text = "List of devices attached\n\
            R58M  no permissions (missing udev rules? user is in the plugdev group); see [http://developer.android.com/tools/device.html] usb:1-1 transport_id:1\n";
        assert!(parse_adb_devices(text) == [Phone::NoPermission]);
    }

    #[test]
    fn an_offline_phone_on_usb_is_listed_as_stuck() {
        let text = "List of devices attached\nZX1  offline usb:1-1 transport_id:2\n";
        assert!(parse_adb_devices(text) == [Phone::Stuck]);
    }

    #[test]
    fn an_offline_phone_on_wifi_is_left_out() {
        // adb keeps a phone that left the network as offline for a while; unplugging means nothing there.
        let text = "List of devices attached\n192.168.1.5:41235  offline\n";
        assert!(parse_adb_devices(text).is_empty());
    }

    fn usb(serial: &str) -> Phone {
        Phone::Adb {
            serial: serial.into(),
            model: "Pixel".into(),
            wifi: is_wifi(serial),
            battery: None,
            level: None,
            charging: None,
            form: Form::Phone,
        }
    }

    fn serials(phones: &[Phone]) -> Vec<&str> {
        phones
            .iter()
            .filter_map(|p| match p {
                Phone::Adb { serial, .. } => Some(serial.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_phone_on_both_usb_and_wifi_is_listed_once_by_usb() {
        let mut phones = vec![usb("192.168.1.5:41235"), usb("R58M")];
        drop_wifi_twins(&mut phones, |_| "R58M".into());
        assert_eq!(serials(&phones), ["R58M"]);
    }

    #[test]
    fn a_wifi_phone_with_the_serial_of_another_on_usb_is_still_listed() {
        // Two cheap phones with one serial number; Android's ID tells them apart.
        let mut phones = vec![usb("0123456789ABCDEF"), usb("192.168.1.6:5555")];
        let android = |serial: &str| if is_wifi(serial) { "a1" } else { "b2" };
        drop_wifi_twins(&mut phones, |s| {
            twin_key("0123456789ABCDEF", Some(android(s)))
        });
        assert_eq!(serials(&phones), ["0123456789ABCDEF", "192.168.1.6:5555"]);
        // One phone on both: the same serial number and ID.
        let mut phones = vec![usb("192.168.1.5:5555"), usb("R58M")];
        drop_wifi_twins(&mut phones, |_| twin_key("R58M", Some("c3\n")));
        assert_eq!(serials(&phones), ["R58M"]);
    }

    #[test]
    fn two_usb_phones_that_give_the_same_id_are_both_listed() {
        // Cheap phones can share a serial such as 0123456789ABCDEF.
        let mut phones = vec![usb("0123456789ABCDEF"), usb("emulator-5554")];
        drop_wifi_twins(&mut phones, |_| "0123456789ABCDEF".into());
        assert_eq!(serials(&phones), ["0123456789ABCDEF", "emulator-5554"]);
    }

    #[test]
    fn two_wifi_phones_that_give_the_same_id_are_both_listed() {
        let mut phones = vec![usb("192.168.1.5:5555"), usb("192.168.1.6:5555")];
        drop_wifi_twins(&mut phones, |_| "same".into());
        assert_eq!(serials(&phones), ["192.168.1.5:5555", "192.168.1.6:5555"]);
    }

    fn mtp(serial: &str) -> Mtp {
        Mtp {
            serial: Some(serial.into()),
            name: serial.into(),
        }
    }

    fn in_file_transfer(phones: &[Phone]) -> Vec<&str> {
        phones
            .iter()
            .filter_map(|p| match p {
                Phone::Mtp { name } => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_device_not_usable_on_adb_does_not_hide_a_phone_in_file_transfer_mode() {
        let tv = Phone::Adb {
            serial: "TV1".into(),
            model: "TV".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: Form::Tv,
        };
        for adb in [vec![Phone::Unauthorized], vec![tv], vec![Phone::Stuck]] {
            let phones = with_mtp(adb, vec![mtp("R58M")]);
            assert_eq!(in_file_transfer(&phones), ["R58M"]);
            assert!(!phones.contains(&Phone::Stuck));
        }
    }

    #[test]
    fn a_phone_on_adb_by_usb_is_not_listed_again_in_file_transfer_mode() {
        let phones = with_mtp(vec![usb("R58M")], vec![mtp("R58M"), mtp("OTHER")]);
        assert_eq!(serials(&phones), ["R58M"]);
        assert_eq!(in_file_transfer(&phones), ["OTHER"]);
    }

    /// adb on Linux says "no permissions" for a phone with USB debugging on that this user may
    /// not open; the same phone also shows in File transfer mode.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_device_without_usb_access_is_said_beside_a_phone_in_file_transfer_mode() {
        let phones = with_mtp(vec![Phone::NoPermission], vec![mtp("R58M")]);
        assert_eq!(in_file_transfer(&phones), ["R58M"]);
        assert!(phones.contains(&Phone::NoPermission));

        let phones = with_mtp(vec![Phone::NoPermission, usb("OTHER")], vec![mtp("R58M")]);
        assert!(!phones.contains(&Phone::NoPermission));
    }

    #[test]
    fn a_stuck_device_is_said_only_when_nothing_else_is_there() {
        assert!(with_mtp(vec![Phone::Stuck], Vec::new()) == [Phone::Stuck]);
        assert!(with_mtp(Vec::new(), Vec::new()).is_empty());
    }

    #[test]
    fn tells_wifi_serials_from_usb_ones() {
        assert!(is_wifi("192.168.1.5:41235"));
        assert!(is_wifi("adb-R58M-x._adb-tls-connect._tcp"));
        assert!(!is_wifi("R58M"));
        assert!(!is_wifi("emulator-5554"));
    }

    #[test]
    fn the_form_is_read_from_its_own_line_wherever_it_comes() {
        let state = "Current Battery Service state:\n  level: 85\n__pb_form=nosdcard,watch\nWARNING: linker: unused DT entry\n";
        assert!(form_in(state) == Form::Watch);
    }

    #[test]
    fn a_phone_that_gave_no_form_line_is_a_phone() {
        // Cut short before the form line: the battery lines say nothing about the form.
        assert!(form_in("Current Battery Service state:\n  tv\n") == Form::Phone);
    }

    #[test]
    fn tells_tvs_and_watches_from_phones() {
        assert!(device_form("tv\n") == Form::Tv);
        assert!(device_form("nosdcard,watch") == Form::Watch);
        assert!(device_form("default") == Form::Phone);
        assert!(device_form("") == Form::Phone);
    }

    #[cfg(not(windows))]
    #[test]
    fn no_windows_tool_is_started_to_look_for_a_usb_problem_off_windows() {
        let listed = usb_problem_from(|| unreachable!("pnputil was started"));
        assert!(!listed);
    }

    #[test]
    fn spots_a_usb_device_windows_could_not_read() {
        let device = |id: &str, class: &str| {
            format!(
                "Instance ID:    {id}\r\nClass Name:     {class}\r\nStatus:     Problem\r\n\r\n"
            )
        };
        let unread = device(r"USB\VID_0000&PID_0002\5&2d7e1a2c&0&3", "USB");
        let file_transfer = device(r"USB\VID_22B8&PID_2E82\ABC123", "WPD");
        let camera = device(r"USB\VID_30C9&PID_00C2&MI_00\6&1234ABCD", "Camera");
        let other_bus = device(r"PCI\VEN_0000&DEV_0002\1", "WPD");
        assert!(usb_failed(&unread));
        assert!(usb_failed(&file_transfer));
        assert!(!usb_failed(&camera));
        assert!(!usb_failed(&other_bus));
        // The class of one device must not count for the USB ID of another.
        assert!(!usb_failed(&(camera + &other_bus)));
        assert!(!usb_failed("No devices were found on the system.\r\n"));
    }

    #[test]
    fn warns_only_on_low_battery_without_charger() {
        let dump = |level: u8, usb: bool| {
            format!(
                "Current Battery Service state:\n  AC powered: false\n  USB powered: {usb}\n  Wireless powered: false\n  level: {level}\n"
            )
        };
        assert_eq!(low_battery(&dump(12, false)), Some(12));
        assert_eq!(low_battery(&dump(12, true)), None);
        assert_eq!(low_battery(&dump(20, false)), None);
        assert_eq!(low_battery(""), None);
        assert_eq!(battery_level(&dump(82, true)), Some(82));
        assert_eq!(battery_level(""), None);
    }
}
