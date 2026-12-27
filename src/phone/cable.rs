//! How fast the USB cable to a phone runs, as the computer's USB port agreed it with the phone.

use nusb::{MaybeFuture, Speed};

/// What a slow cable or port means for a backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlowCable {
    /// USB 1 speed, about 1 MB a second: a damaged cable, an old hub or a dirty plug.
    Crawls,
    /// USB 2 speed, up to about 40 MB a second, though the phone says it can do USB 3.
    CouldBeFaster,
}

impl SlowCable {
    /// What to tell the user.
    pub fn advice(self) -> &'static str {
        match self {
            SlowCable::Crawls => {
                "The USB connection is very slow, about 1 MB a second. Unplug the phone, then try another cable and a USB port on the computer itself, not on a hub."
            }
            SlowCable::CouldBeFaster => {
                "The cable or port runs at USB 2 speed, and this phone can go faster. A USB 3 cable in a USB 3 port copies big backups sooner."
            }
        }
    }
}

/// How the cable to the phone with this adb serial holds a backup back, or None when it does
/// not, the phone is not on USB, or the computer does not say.
pub fn slow_cable(serial: &str) -> Option<SlowCable> {
    let device = nusb::list_devices()
        .wait()
        .ok()?
        .find(|d| d.serial_number() == Some(serial))?;
    slow_at(device.speed()?, device.usb_version())
}

/// What `speed` means for a phone that names USB version `usb`. A phone that can do USB 3 says
/// 2.10 while it runs at USB 2 speed; one that cannot says 2.00 or 2.01, and no cable helps it.
fn slow_at(speed: Speed, usb: u16) -> Option<SlowCable> {
    match speed {
        Speed::Low | Speed::Full => Some(SlowCable::Crawls),
        Speed::High if usb >= 0x0210 => Some(SlowCable::CouldBeFaster),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connection_a_better_cable_would_speed_up_is_called_slow() {
        let usb2_phone = slow_at(Speed::High, 0x0200);
        let usb2_phone_saving_power = slow_at(Speed::High, 0x0201);
        let usb3_phone_on_usb2 = slow_at(Speed::High, 0x0210);
        let usb3_phone = slow_at(Speed::Super, 0x0320);
        let bad_cable = slow_at(Speed::Full, 0x0200);

        assert_eq!(usb2_phone, None);
        assert_eq!(usb2_phone_saving_power, None);
        assert_eq!(usb3_phone_on_usb2, Some(SlowCable::CouldBeFaster));
        assert_eq!(usb3_phone, None);
        assert_eq!(bad_cable, Some(SlowCable::Crawls));
    }

    #[test]
    fn a_phone_not_on_usb_has_no_slow_cable() {
        assert_eq!(slow_cable("192.168.1.20:5555"), None);
    }
}
