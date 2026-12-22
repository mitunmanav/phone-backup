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
    /// Fill of the main button while it cannot be pressed.
    pub(crate) idle: Color32,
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

/// The high-contrast colours are in use, as Settings or the system asks (see [`apply_look`]).
static CONTRAST: AtomicBool = AtomicBool::new(false);

/// Whether the high-contrast colours are in use.
pub(crate) fn contrast_on() -> bool {
    CONTRAST.load(Ordering::Relaxed)
}

pub(crate) fn tokens(dark: bool) -> Tokens {
    if contrast_on() {
        contrast_tokens(dark)
    } else {
        tokens_with(dark, GREY.load(Ordering::Relaxed))
    }
}

/// The high-contrast colours: every text at least 7:1 on every surface, and every edge drawn in
/// the text's own colour.
fn contrast_tokens(dark: bool) -> Tokens {
    let hex = |h: u32| Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8);
    if dark {
        Tokens {
            bg: Color32::BLACK,
            layer: Color32::BLACK,
            surface: Color32::BLACK,
            field: Color32::BLACK,
            line: hex(0xC8C8C8),
            border: Color32::WHITE,
            hover: hex(0x333333),
            ink: Color32::WHITE,
            muted: hex(0xEBEBEB),
            accent: hex(0xFFC08A),
            on_accent: Color32::BLACK,
            idle: hex(0x333333),
            glint: Color32::WHITE,
            info: Color32::BLACK,
            warning: hex(0xFFD75E),
            error: hex(0xFFB3AB),
        }
    } else {
        Tokens {
            bg: Color32::WHITE,
            layer: Color32::WHITE,
            surface: Color32::WHITE,
            field: Color32::WHITE,
            line: hex(0x4A4A4A),
            border: Color32::BLACK,
            hover: hex(0xE4E4E4),
            ink: Color32::BLACK,
            muted: hex(0x262626),
            accent: hex(0x6B2F0A),
            on_accent: Color32::WHITE,
            idle: hex(0xE4E4E4),
            glint: hex(0xE39C66),
            info: Color32::WHITE,
            warning: hex(0x5A3A00),
            error: hex(0x8A0E08),
        }
    }
}

/// What the system says of high contrast.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct SystemContrast {
    pub(crate) on: bool,
    /// Its high-contrast colours are light on dark (true) or dark on light. None: they follow
    /// the usual dark or light setting.
    pub(crate) dark: Option<bool>,
}

/// Windows' "Contrast themes" setting: whether one is on, and whether its window is dark.
#[cfg(windows)]
pub(crate) fn system_contrast() -> SystemContrast {
    use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, GetSysColor};
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW};
    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut said = HIGHCONTRASTW {
        cbSize: size,
        dwFlags: 0,
        lpszDefaultScheme: std::ptr::null_mut(),
    };
    // SAFETY: this action fills one HIGHCONTRASTW of the size given, which outlives the call.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size,
            (&mut said as *mut HIGHCONTRASTW).cast(),
            0,
        )
    };
    if read == 0 || said.dwFlags & HCF_HIGHCONTRASTON == 0 {
        return SystemContrast::default();
    }
    // SAFETY: takes a number and returns one.
    let window = unsafe { GetSysColor(COLOR_WINDOW) };
    SystemContrast {
        on: true,
        dark: Some(is_dark(window)),
    }
}

/// The Linux desktop's "High contrast" setting, as it last said. It has no colours of its own to
/// follow, so dark or light stays as chosen.
#[cfg(target_os = "linux")]
pub(crate) fn system_contrast() -> SystemContrast {
    SystemContrast {
        on: STRONG
            .get_or_init(read_desktop_contrast)
            .load(Ordering::Relaxed),
        dark: None,
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn system_contrast() -> SystemContrast {
    SystemContrast::default()
}

/// Whether the Linux desktop said something new about contrast since this was last asked.
#[cfg(target_os = "linux")]
pub(crate) fn contrast_changed() -> bool {
    STRONG_NEWS.swap(false, Ordering::Relaxed)
}

/// Whether a colour as Windows gives it (0x00BBGGRR) is one that light text goes on.
#[cfg(any(windows, test))]
fn is_dark(colour: u32) -> bool {
    let part = |shift: u32| (colour >> shift) & 0xFF;
    // How bright the eye finds red, green and blue, in thousandths.
    part(0) * 299 + part(8) * 587 + part(16) * 114 < 128_000
}

/// Puts the colours in place: high contrast when `choice` says so, or when it is None and the
/// `system` does. With "Follow Windows" the window takes the contrast theme's own dark or light:
/// Windows says "light" to every app while any contrast theme is on.
pub(crate) fn apply_look(ctx: &egui::Context, choice: Option<bool>, system: SystemContrast) {
    CONTRAST.store(choice.unwrap_or(system.on), Ordering::Relaxed);
    let follows = ctx.options(|o| o.theme_preference) == egui::ThemePreference::System;
    let as_system = |dark: bool| system.dark.filter(|_| follows).unwrap_or(dark);
    ctx.set_visuals_of(egui::Theme::Light, visuals(as_system(false)));
    ctx.set_visuals_of(egui::Theme::Dark, visuals(as_system(true)));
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
            idle: n(0x2C),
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
            idle: hex(0xE2E2E2),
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

/// The Linux desktop's three settings the window opens with, each asked once: a portal that is
/// slow to answer costs up to a second a question.
#[cfg(target_os = "linux")]
static MOTION: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
static DARK: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
static STRONG: std::sync::OnceLock<AtomicBool> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
static STRONG_NEWS: AtomicBool = AtomicBool::new(false);

/// Asks the Linux desktop for the settings the window opens with, each on a thread of its own,
/// as the app starts: their answers come while the window is made, not one after another
/// before it shows.
#[cfg(target_os = "linux")]
pub(crate) fn ask_desktop_ahead() {
    ask_ahead(&MOTION, desktop_motion);
    ask_ahead(&DARK, read_desktop_dark);
    ask_ahead(&STRONG, read_desktop_contrast);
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
/// [`ask_desktop_ahead`]); later changes come through [`follow_desktop_look`].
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

/// Whether the Linux desktop asks for high contrast: the settings portal's standard key, or
/// GNOME's own where the portal is older than that key.
#[cfg(target_os = "linux")]
fn read_desktop_contrast() -> AtomicBool {
    let standard = desktop_setting("org.freedesktop.appearance", "contrast");
    let on = match standard.as_deref().and_then(portal_number) {
        Some(wish) => wish == 1,
        None => desktop_setting("org.gnome.desktop.a11y.interface", "high-contrast")
            .and_then(|reply| portal_bool(&reply))
            .unwrap_or(false),
    };
    AtomicBool::new(on)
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

/// The match rules for the settings portal's news that the desktop's wish for dark or light, or
/// for high contrast, changed.
#[cfg(target_os = "linux")]
const LOOK_CHANGED: [&str; 2] = [
    "type='signal',interface='org.freedesktop.portal.Settings',member='SettingChanged',arg0='org.freedesktop.appearance'",
    "type='signal',interface='org.freedesktop.portal.Settings',member='SettingChanged',arg0='org.gnome.desktop.a11y.interface',arg1='high-contrast'",
];

/// The listener that follows the desktop's look, ended as the app closes.
#[cfg(target_os = "linux")]
static LISTENER: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

/// Follows the Linux desktop's look while the app runs, as Windows' own settings are followed.
/// `set_dark` gets each new wish for dark or light, as [`desktop_dark`] reads it, and `redraw`
/// is called for high contrast, which [`system_contrast`] then tells. dbus-monitor, from the
/// same package as dbus-send, passes on the settings portal's news; without it the wishes read
/// at start stay.
#[cfg(target_os = "linux")]
pub(crate) fn follow_desktop_look(
    set_dark: impl Fn(Option<bool>) + Send + 'static,
    redraw: impl Fn() + Send + 'static,
) {
    use std::io::BufRead;
    std::thread::spawn(move || {
        let started = std::process::Command::new("/usr/bin/dbus-monitor")
            .arg("--session")
            .args(LOOK_CHANGED)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = started else { return };
        let out = child.stdout.take();
        *LISTENER.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let mut news = LookNews::default();
        for line in out
            .into_iter()
            .flat_map(|o| std::io::BufReader::new(o).lines())
        {
            let Ok(line) = line else { break };
            match news.read(&line) {
                Some(Look::Dark(dark)) => set_dark(dark),
                Some(Look::Contrast(on)) => {
                    STRONG
                        .get_or_init(|| AtomicBool::new(on))
                        .store(on, Ordering::Relaxed);
                    STRONG_NEWS.store(true, Ordering::Relaxed);
                    redraw();
                }
                None => {}
            }
        }
        stop_following_desktop_look();
    });
}

/// Ends the listener of [`follow_desktop_look`], as the app closes.
#[cfg(target_os = "linux")]
pub(crate) fn stop_following_desktop_look() {
    if let Some(mut child) = LISTENER.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// A new wish of the desktop.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    /// Dark (true), light (false) or none.
    Dark(Option<bool>),
    Contrast(bool),
}

/// Reads dbus-monitor's printout line by line for the news of [`LOOK_CHANGED`]: a signal line
/// that names `SettingChanged`, then its words, the setting's name (`string "color-scheme"`)
/// and last the new wish (`variant uint32 1`).
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct LookNews {
    in_change: bool,
    /// The last word before the wish: the setting's name.
    key: String,
}

#[cfg(any(target_os = "linux", test))]
impl LookNews {
    /// The new wish once `line` holds it.
    fn read(&mut self, line: &str) -> Option<Look> {
        if !line.starts_with(char::is_whitespace) {
            self.in_change = line.contains("member=SettingChanged");
            return None;
        }
        if !self.in_change {
            return None;
        }
        if let Some(word) = line.trim().strip_prefix("string ") {
            self.key = word.trim_matches('"').to_string();
            return None;
        }
        self.in_change = false;
        match self.key.as_str() {
            "color-scheme" => Some(Look::Dark(match portal_number(line)? {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            })),
            "contrast" => Some(Look::Contrast(portal_number(line)? == 1)),
            "high-contrast" => Some(Look::Contrast(portal_bool(line)?)),
            _ => None,
        }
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

/// The number in a printed settings reply: `variant variant uint32 1`.
#[cfg(any(target_os = "linux", test))]
fn portal_number(reply: &str) -> Option<u32> {
    let mut words = reply.split_whitespace().skip_while(|w| *w != "uint32");
    words.next()?;
    words.next()?.parse().ok()
}

/// The yes or no in a printed settings reply: `variant variant boolean false`.
#[cfg(any(target_os = "linux", test))]
fn portal_bool(reply: &str) -> Option<bool> {
    let mut words = reply.split_whitespace().skip_while(|w| *w != "boolean");
    words.next()?;
    words.next()?.parse().ok()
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
    fn a_change_of_the_desktops_look_is_read_as_it_comes() {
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
signal time=9.8 sender=:1.12 -> destination=(null destination) serial=960 path=/org/freedesktop/portal/desktop; interface=org.freedesktop.portal.Settings; member=SettingChanged
   string \"org.freedesktop.appearance\"
   string \"accent-color\"
   variant       struct {
         double 0.2
      }
signal time=10.1 sender=:1.12 -> destination=(null destination) serial=961 path=/org/freedesktop/portal/desktop; interface=org.freedesktop.portal.Settings; member=SettingChanged
   string \"org.freedesktop.appearance\"
   string \"contrast\"
   variant       uint32 1
signal time=12.0 sender=:1.12 -> destination=(null destination) serial=970 path=/org/freedesktop/portal/desktop; interface=org.freedesktop.portal.Settings; member=SettingChanged
   string \"org.gnome.desktop.a11y.interface\"
   string \"high-contrast\"
   variant       boolean false
";
        let mut news = LookNews::default();
        let wishes: Vec<Look> = printed.lines().filter_map(|l| news.read(l)).collect();
        assert_eq!(
            wishes,
            [
                Look::Dark(Some(true)),
                Look::Dark(Some(false)),
                Look::Dark(None),
                Look::Contrast(true),
                Look::Contrast(false),
            ]
        );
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
    fn high_contrast_text_and_edges_stand_out_far_more() {
        for dark in [false, true] {
            let t = contrast_tokens(dark);
            for back in [t.bg, t.layer, t.surface, t.field, t.hover, t.info, t.idle] {
                for text in [t.ink, t.muted, t.accent, t.warning, t.error] {
                    assert!(contrast(text, back) >= 7.0, "{text:?} on {back:?}");
                }
                for edge in [t.border, t.line] {
                    assert!(contrast(edge, back) >= 4.5, "edge {edge:?} on {back:?}");
                }
            }
            assert!(contrast(t.on_accent, t.accent) >= 7.0);
        }
    }

    #[test]
    fn a_contrast_theme_with_a_dark_window_gives_a_dark_app() {
        // Windows' own four: Aquatic, Desert, Dusk and Night sky, their window colours.
        for (window, dark) in [
            (0x0020_2020, true),
            (0x00EF_FAFF, false),
            (0x0036_322D, true),
            (0x0000_0000, true),
        ] {
            assert_eq!(is_dark(window), dark, "{window:06x}");
        }

        let ctx = egui::Context::default();
        let night = SystemContrast {
            on: true,
            dark: Some(true),
        };
        let dark_in = |theme| ctx.style_of(theme).visuals.dark_mode;
        apply_look(&ctx, Some(false), night);
        assert!(dark_in(egui::Theme::Light) && dark_in(egui::Theme::Dark));
        // A theme chosen in Settings wins over the system's.
        ctx.set_theme(egui::Theme::Light);
        apply_look(&ctx, Some(false), night);
        assert!(!dark_in(egui::Theme::Light) && dark_in(egui::Theme::Dark));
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
