use crate::*;

/// Neutral greys with copper as the only hue, apart from warnings and errors.
pub(crate) struct Tokens {
    /// The window: the page list and the command bar sit on it.
    pub(crate) bg: Color32,
    /// The page beside the page list: flush with `bg`.
    pub(crate) layer: Color32,
    /// Panels and dialogs on the page: one step away from `bg`.
    pub(crate) surface: Color32,
    pub(crate) field: Color32,
    pub(crate) line: Color32,
    /// Edges of fields, tick boxes and buttons: at least 3:1 against `surface` and `field`.
    pub(crate) border: Color32,
    /// Hovered and current rows of the page list.
    pub(crate) hover: Color32,
    pub(crate) ink: Color32,
    pub(crate) muted: Color32,
    /// Fill of the main button and progress, and links: at least 4.5:1 on every surface.
    pub(crate) accent: Color32,
    pub(crate) on_accent: Color32,
    /// The light running along the backup cable.
    pub(crate) glint: Color32,
    /// Behind what a finished job says.
    pub(crate) info: Color32,
    /// Needs attention but nothing has failed, such as low battery.
    pub(crate) warning: Color32,
    pub(crate) error: Color32,
}

/// How far dark mode's greys sit above pure black, chosen in Settings.
pub(crate) static GREY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Lighter than this and red error text on a hovered row drops below 4.5:1.
pub(crate) const GREY_MAX: u8 = 28;

pub(crate) fn tokens(dark: bool) -> Tokens {
    tokens_with(dark, GREY.load(Ordering::Relaxed))
}

/// The colours for a theme and a dark-mode grey, without reading the setting.
pub(crate) fn tokens_with(dark: bool, grey: u8) -> Tokens {
    let hex = |h: u32| Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8);
    if dark {
        // Red, green and blue stay equal, so a lighter dark mode never leans to a colour.
        let g = grey.min(GREY_MAX);
        let n = |v: u8| Color32::from_gray(v + g);
        Tokens {
            bg: n(0x00),
            layer: n(0x00),
            surface: n(0x10),
            field: n(0x00),
            line: n(0x2C),
            border: hex(0x8C8C8C),
            hover: n(0x1E),
            ink: hex(0xF4F4F4),
            muted: hex(0xB0B0B0),
            accent: hex(0xE39C66),
            on_accent: hex(0x1A0E05),
            glint: hex(0xFFE0C4),
            info: hex(0x29211A),
            warning: hex(0xE8B44C),
            error: hex(0xF2857B),
        }
    } else {
        Tokens {
            bg: hex(0xF5F5F5),
            layer: hex(0xF5F5F5),
            surface: hex(0xFFFFFF),
            field: hex(0xF5F5F5),
            line: hex(0xE2E2E2),
            border: hex(0x858585),
            hover: hex(0xECECEC),
            ink: hex(0x141414),
            muted: hex(0x5C5C5C),
            accent: hex(0xA5531E),
            on_accent: hex(0xFFFFFF),
            glint: hex(0xE39C66),
            info: hex(0xF8F1ED),
            warning: hex(0x8A5A00),
            error: hex(0xB3261E),
        }
    }
}

pub(crate) fn visuals(dark: bool) -> egui::Visuals {
    let t = tokens(dark);
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = t.bg;
    v.window_fill = t.surface;
    v.extreme_bg_color = t.field;
    v.override_text_color = Some(t.ink);
    v.hyperlink_color = t.accent;
    v.selection.bg_fill = t.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(2.0, t.accent);
    v.widgets.inactive.weak_bg_fill = t.surface;
    v.widgets.inactive.bg_fill = t.field;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, t.border);
    v.widgets.hovered.weak_bg_fill = t.hover;
    v.widgets.hovered.bg_fill = t.hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.accent);
    // egui draws keyboard focus with the pressed style; 2 px of ink makes it visible on every fill.
    v.widgets.active.bg_stroke = Stroke::new(2.0, t.ink);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        // Windows 11: 4 px on controls, 8 px on dialogs and menus.
        w.corner_radius = 4.into();
    }
    v.window_corner_radius = 8.into();
    v.menu_corner_radius = 8.into();
    v
}

/// Windows' "Animation effects" setting, or the Linux desktop's (see [`desktop_setting`]). Off:
/// pages and the page marker change at once.
pub(crate) fn motion_on() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
        };
        let mut on = 1i32;
        // SAFETY: this action writes one BOOL through the pointer, which outlives the call.
        unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut on as *mut i32).cast(),
                0,
            )
        };
        on != 0
    }
    #[cfg(target_os = "linux")]
    return *MOTION.get_or_init(desktop_motion);
    #[cfg(not(any(windows, target_os = "linux")))]
    true
}

/// The Linux desktop's two settings the window opens with, each asked once: a portal that is
/// slow to answer costs up to a second a question.
#[cfg(target_os = "linux")]
static MOTION: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
static DARK: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();

/// Asks the Linux desktop for the settings the window opens with, each on a thread of its own,
/// as the app starts: their answers come while the window is made, not one after another
/// before it shows.
#[cfg(target_os = "linux")]
pub(crate) fn ask_desktop_ahead() {
    ask_ahead(&MOTION, desktop_motion);
    ask_ahead(&DARK, read_desktop_dark);
}

/// Starts `ask` on a thread of its own to fill `cell`: a first read of the cell meanwhile waits
/// for that answer, and `ask` runs once however many read it.
#[cfg(any(target_os = "linux", test))]
fn ask_ahead<T: Send + Sync + 'static>(
    cell: &'static std::sync::OnceLock<T>,
    ask: impl FnOnce() -> T + Send + 'static,
) {
    std::thread::spawn(move || {
        cell.get_or_init(ask);
    });
}

/// The Linux desktop's "Animations" setting; on when it does not say.
#[cfg(target_os = "linux")]
fn desktop_motion() -> bool {
    desktop_setting("org.gnome.desktop.interface", "enable-animations")
        .and_then(|reply| portal_bool(&reply))
        .unwrap_or(true)
}

/// Whether the Linux desktop asks for dark, as its settings say (the desktop's standard
/// `org.freedesktop.appearance color-scheme`). None when it has no wish or does not say; the
/// window then follows what the window system says, or stays dark. Asked once (see
/// [`ask_desktop_ahead`]); later changes come through [`follow_desktop_theme`].
#[cfg(target_os = "linux")]
pub(crate) fn desktop_dark() -> Option<bool> {
    *DARK.get_or_init(read_desktop_dark)
}

#[cfg(target_os = "linux")]
fn read_desktop_dark() -> Option<bool> {
    let reply = desktop_setting("org.freedesktop.appearance", "color-scheme")?;
    // 1 asks for dark, 2 for light, 0 says nothing.
    match portal_number(&reply)? {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// The theme the window falls back on when the window system does not say: as the Linux desktop
/// asks (see [`desktop_dark`]), or egui's own when it has no wish.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn fallback_theme(dark: Option<bool>) -> egui::Theme {
    match dark {
        Some(true) => egui::Theme::Dark,
        Some(false) => egui::Theme::Light,
        None => egui::Options::default().fallback_theme,
    }
}

/// The match rule for the settings portal's news that the desktop's dark or light wish changed.
#[cfg(target_os = "linux")]
const THEME_CHANGED: &str = "type='signal',interface='org.freedesktop.portal.Settings',member='SettingChanged',arg0='org.freedesktop.appearance',arg1='color-scheme'";

/// The listener that follows the desktop's dark or light wish, ended as the app closes.
#[cfg(target_os = "linux")]
static LISTENER: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

/// Follows the Linux desktop's dark or light wish while the app runs, as Windows' own setting
/// is followed: `set` gets each new wish, as [`desktop_dark`] reads it, as soon as the desktop
/// changes it. dbus-monitor, from the same package as dbus-send, passes on the settings
/// portal's news; without it the wish read at start stays.
#[cfg(target_os = "linux")]
pub(crate) fn follow_desktop_theme(set: impl Fn(Option<bool>) + Send + 'static) {
    use std::io::BufRead;
    std::thread::spawn(move || {
        let started = std::process::Command::new("/usr/bin/dbus-monitor")
            .args(["--session", THEME_CHANGED])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = started else { return };
        let out = child.stdout.take();
        *LISTENER.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let mut news = ThemeNews::default();
        for line in out
            .into_iter()
            .flat_map(|o| std::io::BufReader::new(o).lines())
        {
            let Ok(line) = line else { break };
            if let Some(dark) = news.read(&line) {
                set(dark);
            }
        }
        stop_following_desktop_theme();
    });
}

/// Ends the listener of [`follow_desktop_theme`], as the app closes.
#[cfg(target_os = "linux")]
pub(crate) fn stop_following_desktop_theme() {
    if let Some(mut child) = LISTENER.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Reads dbus-monitor's printout line by line for the news of [`THEME_CHANGED`]: a signal line
/// that names `SettingChanged`, then its words, the last of them the new wish
/// (`variant uint32 1`).
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct ThemeNews {
    in_change: bool,
}

#[cfg(any(target_os = "linux", test))]
impl ThemeNews {
    /// The new wish once `line` holds it: dark (true), light (false) or none.
    fn read(&mut self, line: &str) -> Option<Option<bool>> {
        if !line.starts_with(char::is_whitespace) {
            self.in_change = line.contains("member=SettingChanged");
            return None;
        }
        if !self.in_change {
            return None;
        }
        let wish = portal_number(line)?;
        self.in_change = false;
        Some(match wish {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        })
    }
}

/// One of the desktop's settings, as the settings portal (the desktop's own service for apps)
/// answers for `namespace` and `key`: its whole printed reply. None when no portal answers
/// within a second.
#[cfg(target_os = "linux")]
fn desktop_setting(namespace: &str, key: &str) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/dbus-send")
        .args(["--session", "--print-reply", "--reply-timeout=1000"])
        .arg("--dest=org.freedesktop.portal.Desktop")
        .arg("/org/freedesktop/portal/desktop")
        .arg("org.freedesktop.portal.Settings.Read")
        .arg(format!("string:{namespace}"))
        .arg(format!("string:{key}"))
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The token after `marker` in a printed settings reply.
#[cfg(any(target_os = "linux", test))]
fn portal_value<'a>(reply: &'a str, marker: &str) -> Option<&'a str> {
    let mut words = reply.split_whitespace().skip_while(|w| *w != marker);
    words.next()?;
    words.next()
}

/// The number in a printed settings reply: `variant variant uint32 1`.
#[cfg(any(target_os = "linux", test))]
fn portal_number(reply: &str) -> Option<u32> {
    portal_value(reply, "uint32")?.parse().ok()
}

/// The yes or no in a printed settings reply: `variant variant boolean false`.
#[cfg(any(target_os = "linux", test))]
fn portal_bool(reply: &str) -> Option<bool> {
    portal_value(reply, "boolean")?.parse().ok()
}

pub(crate) fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktops_settings_are_read_from_its_printed_reply() {
        let head =
            "method return time=1.2 sender=:1.4 -> destination=:1.9 serial=7 reply_serial=2\n";
        let dark = format!("{head}   variant       variant          uint32 1\n");
        assert_eq!(portal_number(&dark), Some(1));
        let still = format!("{head}   variant       variant          boolean false\n");
        assert_eq!(portal_bool(&still), Some(false));
        assert_eq!(portal_number(&still), None);
        assert_eq!(portal_bool(&dark), None);
        assert_eq!(portal_number("uint32"), None);
    }

    #[test]
    fn a_setting_asked_ahead_is_asked_once_and_waited_for() {
        static CELL: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        let (started, asking) = std::sync::mpsc::channel();
        let (go, answer) = std::sync::mpsc::channel::<()>();

        ask_ahead(&CELL, move || {
            started.send(()).unwrap();
            answer.recv().unwrap();
            7
        });
        asking.recv().unwrap();
        go.send(()).unwrap();

        // Read while the question may still be out: its answer, never a second question.
        assert_eq!(*CELL.get_or_init(|| panic!("asked twice")), 7);
    }

    #[test]
    fn a_change_of_the_desktops_dark_or_light_wish_is_read_as_it_comes() {
        let printed = "signal time=1.0 sender=org.freedesktop.DBus -> destination=:1.80 serial=2 path=/org/freedesktop/DBus; interface=org.freedesktop.DBus; member=NameAcquired
   string \":1.80\"
signal time=2.5 sender=:1.12 -> destination=(null destination) serial=901 path=/org/freedesktop/portal/desktop; interface=org.freedesktop.portal.Settings; member=SettingChanged
   string \"org.freedesktop.appearance\"
   string \"color-scheme\"
   variant       uint32 1
signal time=9.1 sender=:1.12 -> destination=(null destination) serial=950 path=/org/freedesktop/portal/desktop; interface=org.freedesktop.portal.Settings; member=SettingChanged
   string \"org.freedesktop.appearance\"
   string \"color-scheme\"
   variant       uint32 2
signal time=9.2 sender=:1.12 -> destination=(null destination) serial=951 path=/org/freedesktop/portal/desktop; interface=org.freedesktop.portal.Settings; member=SettingChanged
   string \"org.freedesktop.appearance\"
   string \"color-scheme\"
   variant       uint32 0
";
        let mut news = ThemeNews::default();
        let wishes: Vec<Option<bool>> = printed.lines().filter_map(|l| news.read(l)).collect();
        assert_eq!(wishes, [Some(true), Some(false), None]);
        assert_eq!(fallback_theme(Some(false)), egui::Theme::Light);
        assert_eq!(fallback_theme(Some(true)), egui::Theme::Dark);
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let lum = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_and_edges_stay_readable_in_both_themes() {
        for (dark, grey) in [(false, 0), (true, 0), (true, GREY_MAX)] {
            let t = tokens_with(dark, grey);
            for back in [t.bg, t.surface, t.field, t.hover, t.info] {
                for text in [t.ink, t.muted, t.accent, t.warning, t.error] {
                    assert!(contrast(text, back) >= 4.5, "{text:?} on {back:?}");
                }
            }
            assert!(contrast(t.on_accent, t.accent) >= 4.5);
            for back in [t.bg, t.surface, t.field] {
                assert!(contrast(t.border, back) >= 3.0, "edge on {back:?}");
            }
        }
    }
}
