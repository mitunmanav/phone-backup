#[cfg(any(debug_assertions, test))]
use crate::*;

/// Test data for checking the layout against realistic worst cases. Only `Real` is ever made in
/// a release build: the test data itself is left out of it.
#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(not(debug_assertions), allow(dead_code))]
pub(crate) enum Fixture {
    Real,
    Worst,
    Empty,
    One,
    Many,
    Pixel,
}

#[cfg(any(debug_assertions, test))]
impl App {
    /// The Phone page's Space tab on `list`, with a phone that is nearly full.
    fn show_space(&mut self, list: &str) {
        use phone_backup::backup::PhoneFile;
        use phone_backup::manage::{Room, Tree};
        let file = |path: &str, size: u64| PhoneFile {
            path: format!("/sdcard/{path}"),
            size,
            mtime: 1_765_000_000,
        };
        let mut files: Vec<PhoneFile> = (1..40)
            .map(|i| {
                file(
                    &format!("DCIM/Camera/PXL_20240817_{i:06}.jpg"),
                    i * 90_000_000,
                )
            })
            .collect();
        files.extend([
            file("DCIM/Camera/VID_20240817_183455123_HDR.mp4", 9_400_000_000),
            file(
                "Movies/Family/Grandmother's birthday, the whole evening, second camera.mkv",
                7_100_000_000,
            ),
            file("Download/map-of-europe.zip", 3_200_000_000),
            file("Music/album.flac", 1_400_000_000),
            file("Documents/scan.pdf", 240_000_000),
        ]);
        let mut tree = Tree::of(vec!["/sdcard".into()], files);
        tree.leave_out(vec![
            file("Android/data/com.maps/cache/tiles.bin", 1_300_000_000),
            file("DCIM/.thumbnails/1.jpg", 86_000_000),
        ]);
        let room = Room::of(
            &[("/sdcard", 118_000_000_000, 6_300_000_000)],
            Some(11_000_000_000),
        );
        self.manage.phone = self.adb_phone();
        self.manage.hold(tree, room);
        self.manage.tab = PhoneTab::Space;
        self.manage.space.list = match list {
            "folders" => SpaceList::Folders,
            "empty" => SpaceList::Empty,
            "caches" => SpaceList::Caches,
            _ => SpaceList::Files,
        };
        self.tab = Tab::Phone;
    }

    /// The Phone page's Contacts tab with a few contacts, `what` of it open.
    fn show_people(&mut self, what: &str) {
        use phone_backup::people::{Account, Card, Detail, Person};
        let google = Account {
            kind: "com.google".into(),
            name: "ann@example.com".into(),
        };
        let person = |id: u32, name: &str, phone_only: bool, details: &[(&str, &str, &str)]| {
            let details = details.iter().enumerate().map(|(n, (kind, value, sort))| {
                let fields = [("data1", value), ("data2", sort), ("group_title", value)];
                let fields = fields.iter().map(|(k, v)| (k.to_string(), (**v).into()));
                Detail {
                    id: format!("{id}{n}"),
                    kind: (*kind).into(),
                    fields: fields.collect(),
                }
            });
            Person {
                id: id.to_string(),
                name: name.into(),
                cards: vec![Card {
                    raw: id.to_string(),
                    account: (!phone_only).then(|| google.clone()),
                    read_only: false,
                    details: details.collect(),
                }],
            }
        };
        let mut people = vec![
            person(
                1,
                "Aleksandra Featherstonehaugh",
                false,
                &[
                    ("name", "Aleksandra", ""),
                    ("phone_v2", "+91 98450 12345", "2"),
                    ("phone_v2", "022 5550 0100", "3"),
                    ("email_v2", "aleksandra.featherstonehaugh@example.com", "2"),
                    ("organization", "Lakeside Dental", ""),
                    ("group_membership", "Family", ""),
                ],
            ),
            person(2, "Dana", true, &[("phone_v2", "+91 98450 67890", "2")]),
            person(3, "", true, &[("phone_v2", "1800 22 1234", "2")]),
        ];
        people.extend((4..60).map(|n| {
            let number = format!("+91 98450 {n:05}");
            person(n, "", false, &[("phone_v2", &number, "2")])
        }));
        self.manage.phone = self.adb_phone();
        self.manage.tab = PhoneTab::Contacts;
        self.manage.people.hold(people);
        self.manage.people.show(what);
        self.tab = Tab::Phone;
    }

    /// The Phone page's Messages tab with a few conversations, `what` of it open.
    fn show_texts(&mut self, what: &str) {
        use phone_backup::texts::{Chat, Texts};
        const START: i64 = 1_765_000_000_000;
        let long = "Can you bring the blue folder with the papers for the house? The bank wants the first two pages and the one with the stamp, and they close at four on Fridays.";
        let talk: Vec<(i64, bool, &str)> = (0..30)
            .map(|n| match n % 3 {
                0 => (START + n * 60_000, false, long),
                1 => (START + n * 60_000, true, "On my way."),
                _ => (START + n * 60_000, false, "Thanks!"),
            })
            .collect();
        let mut chats = vec![
            Chat::of("+91 98450 12345", "Aleksandra Featherstonehaugh", &talk),
            Chat::of("HDFCBK", "", &[(START, false, "000000")]),
        ];
        chats.extend((2..40).map(|n| {
            let number = format!("+91 98450 {n:05}");
            Chat::of(
                &number,
                "",
                &[(START - n * 9_000_000, n % 2 == 0, "Thanks!")],
            )
        }));
        let book = [
            ("Aleksandra Featherstonehaugh", "+91 98450 12345"),
            ("Anna", "022 5550 0100"),
            ("Anna", "+91 98450 67890"),
            ("Dana", "+91 98450 24680"),
        ];
        self.manage.phone = self.adb_phone();
        self.manage.tab = PhoneTab::Messages;
        self.manage.texts.hold(Texts {
            chats,
            book: book.map(|(n, to)| (n.to_string(), to.to_string())).to_vec(),
        });
        self.manage.texts.show(what);
        self.tab = Tab::Phone;
    }

    pub(crate) fn load_fixture(&mut self, f: Fixture) {
        self.fixture = f;
        let saved = |name: &str, files: bool, apps: bool, age: Option<u64>| library::Saved {
            path: PathBuf::from(format!(
                r"C:\fixture\{name}_R5CT{:04X}",
                age.unwrap_or(7) * 31
            )),
            name: name.into(),
            files,
            apps,
            personal: [files; 4],
            age_days: age,
            // A size not added up yet, on the backup of unknown date.
            bytes: age.map(|a| 2_147_483_648 + a * 937_000_123),
            password: false,
        };
        let adb = |model: &str, wifi: bool, battery: Option<u8>| Phone::Adb {
            serial: format!("{model}-serial"),
            model: model.into(),
            wifi,
            battery,
            level: battery.or(Some(82)),
            // A phone low on battery is not charging; the others are.
            charging: Some(battery.is_none()),
            form: if model.contains("TV") {
                phone::Form::Tv
            } else {
                phone::Form::Phone
            },
        };
        self.restore_msg = None;
        self.export_msg = None;
        self.result = None;
        self.wifi_msg = None;
        self.verified = None;
        match f {
            Fixture::Real => {
                self.phones = None;
                self.backups.clear();
                let dest = self.dest.clone();
                self.scan(&dest);
            }
            Fixture::Worst => {
                self.phones = Some(vec![adb("Redmi Note 13 Pro+ 5G", true, Some(9))]);
                self.dest = PathBuf::from(
                    r"C:\Users\Aleksandra Wiśniewska-Kowalczyk\OneDrive - Northwind Industries Holdings\Documents\Phone backups",
                );
                self.backups = vec![
                    saved("Redmi Note 13 Pro+ 5G", true, true, Some(0)),
                    // A second phone of the same model: same name, different ID.
                    saved("Redmi Note 13 Pro+ 5G", true, false, Some(1284)),
                    // A folder the user picked by hand, not named "<model>_<id>".
                    saved(
                        "Backup from old phone before factory reset (Aleksandra)",
                        true,
                        true,
                        None,
                    ),
                    saved("Jo", false, true, Some(1)),
                ];
                self.verified = Some((
                    self.backups[0].path.clone(),
                    Err("1,284 files are changed, for example files/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/VID-20240817-WA0007.mp4, files/DCIM/Camera/PXL_20240817_183455123.NIGHT.jpg, files/Download/bartholomew.fitzgerald@northwind-industries-holdings.example.com_invoice.pdf.\n3 files are missing, for example data/sms.txt, apps/com.whatsapp/base.apk, files/ünïcødé 日本.txt.\nBack up again to copy them from the phone, if it still has them.".into()),
                ));
                let exports = self
                    .dest
                    .join("Redmi Note 13 Pro+ 5G_R5CT0000")
                    .join("exports");
                self.export_msg = Some((
                    exports.clone(),
                    Ok(format!(
                        "Exported contacts, call history, messages, calendar, photos and videos to {}.",
                        exports.display()
                    )),
                ));
                self.restore_msg = Some(Err("Copied 1 file back to the phone. 1,284 files were already there. 3 files could not be copied, for example /sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/VID-20240817-WA0007.mp4, /sdcard/DCIM/Camera/PXL_20240817_183455123.NIGHT.jpg, /sdcard/Download/bartholomew.fitzgerald@northwind-industries-holdings.example.com_invoice.pdf. Restore again to retry.\nThe phone was disconnected. Files copied so far stay on the phone; plug it back in and restore again to continue.".into()));
                self.result = Some(Ok(vec![Summary {
                    name: "Redmi Note 13 Pro+ 5G".into(),
                    root: self.dest.clone(),
                    files: 128_456,
                    copied: 1,
                    errors: vec!["x".into()],
                    data: vec![
                        ("Contacts", Kept::Saved),
                        ("Call history", Kept::Refused),
                        ("Messages", Kept::Refused),
                    ],
                    notes: vec![
                        "The phone refused the helper app. On some phones, turn on \"Install via USB\" in Developer options, then try again.".into(),
                        "Some messages may be missing. Android can hide messages from backups, such as recent one-time codes, without saying so.".into(),
                    ],
                    problems: vec![
                        "The SD card 1234-ABCD could not be read, so its files were not backed up this time.".into(),
                    ],
                    full: true,
                    pick: Pick::default(),
                    report_saved: true,
                }]));
                self.wifi_msg = Some(phone::wifi_result(
                    "connect",
                    "failed to connect to 'aleksandras-redmi-note-13-pro-plus.northwind.local:41235': No connection could be made because the target machine actively refused it. (10061)",
                ));
                self.connect_addr =
                    "aleksandras-redmi-note-13-pro-plus.northwind.local:41235".into();
                let long = "Aleksandra's scanned university documents and receipts 2019-2024";
                let list = [
                    ("DCIM/Camera/PXL_20240817_183455123.NIGHT.jpg", 48_213_000_000),
                    ("DCIM/Camera/VID_20240817.mp4", 96_100_000_000),
                    ("Download/bartholomew.fitzgerald@northwind-industries-holdings.example.com_invoice.pdf", 1_200_000),
                    (&format!("{long}/scan.pdf"), 3_400_000_000),
                    ("Music/a.flac", 12_000_000_000),
                    ("Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/VID-1.mp4", 7_000_000_000),
                    ("日本語のフォルダ/メモ.txt", 4_000),
                    ("notes.txt", 0),
                ]
                .iter()
                .map(|(p, s)| (p.to_string(), *s))
                .collect();
                self.sizes = Some((
                    "Redmi Note 13 Pro+ 5G-serial".into(),
                    Some((list, 21_400_000_000)),
                ));
                self.pick.folders = ["DCIM".to_string(), long.to_string(), String::new()].into();
                self.pick.kinds = [true, true, false, true, false];
                self.pick.max_size = Some(4_000_000_000);
                let root = self.backups[0].path.join("files");
                let at = |p: &str, n: u64| (root.join(p), n);
                self.show_dupes(vec![
                    vec![
                        at(r"DCIM\Camera\VID_20240817_183455123_HDR_ultra_long_name.mp4", 1_284_000_000),
                        at(r"Android\media\com.whatsapp\WhatsApp\Media\WhatsApp Video\Sent\VID-20240817-WA0007.mp4", 1_284_000_000),
                    ],
                    vec![
                        at(r"DCIM\Camera\IMG_1.jpg", 3_400_000),
                        at(r"Pictures\Telegram\IMG_1.jpg", 3_400_000),
                        at(r"Download\ünïcødé 日本 IMG_1.jpg", 3_400_000),
                    ],
                ], None);
                self.tool_msg = Some(("contacts", Ok("Merged 1,284 contacts into 1,190, saved as contacts-merged.vcf next to contacts.vcf. The original is unchanged.".into())));
                self.free_pick = Some((self.backups[0].path.clone(), [root.join("x")].into()));
            }
            Fixture::Empty => {
                self.phones = Some(Vec::new());
                self.backups.clear();
            }
            Fixture::One => {
                self.phones = Some(vec![Phone::Mtp { name: "Jo".into() }]);
                self.backups = vec![saved("Jo", true, false, Some(1))];
                let tops = ["", "DCIM", "Download", "Music", "WhatsApp"];
                self.mtp_folders = Some((
                    "Jo".into(),
                    Some(Ok(tops.iter().map(|s| s.to_string()).collect())),
                ));
            }
            // One ordinary phone with USB debugging and a few backups: the everyday case.
            Fixture::Pixel => {
                self.phones = Some(vec![adb("Pixel 8 Pro", false, None)]);
                self.backups = vec![
                    saved("Pixel 8 Pro", true, true, Some(0)),
                    saved("Pixel 8 Pro", true, true, Some(30)),
                    saved("Galaxy S21", true, false, Some(190)),
                ];
                let list = [
                    ("DCIM/Camera/a.jpg", 31_400_000_000),
                    ("DCIM/Camera/a.mp4", 11_200_000_000),
                    ("Music/a.mp3", 2_100_000_000),
                    ("Documents/a.pdf", 3_500_000_000),
                    ("Download/a.zip", 3_100_000_000),
                ]
                .iter()
                .map(|(p, s)| (p.to_string(), *s))
                .collect();
                self.sizes = Some(("Pixel 8 Pro-serial".into(), Some((list, 4_300_000_000))));
            }
            Fixture::Many => {
                self.phones = Some(vec![
                    adb("MiTV AYFR0", true, None),
                    adb("Pixel 8", false, None),
                    adb("Galaxy S23 Ultra", false, Some(14)),
                    adb("Redmi Note 13 Pro+ 5G", true, None),
                ]);
                self.backups = (0..40)
                    .map(|i| saved(&format!("Pixel {}", i % 9), true, i % 3 == 0, Some(i * 17)))
                    .collect();
            }
        }
        self.chosen = self.backups.first().map(|b| b.path.clone());
        self.preview = None;
        if f != Fixture::Real {
            self.scanned = self.dest.clone();
        }
    }

    /// As if the chosen backup had just been checked.
    pub(crate) fn fixture_checked(&mut self) {
        let first_adb = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { serial, .. } => Some(serial.clone()),
            _ => None,
        });
        // The pixel set is for the website and Store pictures: an ordinary, matching result.
        let pixel = self.fixture == Fixture::Pixel;
        self.preview = first_adb.zip(self.chosen.clone()).map(|(serial, path)| {
            let plan = (serial, path, true, true, None, [true; 4]);
            if pixel {
                return (plan, Ok("Files: will copy 6,212 files (2.1 GB) to the phone. 1,284 files already on the phone will be skipped; nothing is replaced.\nApps: will install 38 of 40. The rest are already on the phone.".into()));
            }
            (plan, Ok("Files: will copy 128,456 files (214.7 GB) to the phone. 1,284 files already on the phone will be skipped; nothing is replaced. This phone has no SD card named 3A1F-0C2B or 9C33-6BD5, so those files cannot be restored.\nApps: will install 212 of 214, for example com.northwindindustries.holdings.expensereports.enterprise, com.whatsapp, org.mozilla.firefox. The rest are already on the phone.".into()))
        });
    }
}

#[cfg(any(debug_assertions, test))]
impl App {
    // PB_FIXTURE="worst|empty|one|many|pixel [restore] [checked] [transfer] [tools] [tool=<0-6>] [history] [settings] [sound] [privacy] [license] [intro[=<step>]]
    // [delete|rename|copy|password|password-menu|unlock|recovery] [takeover] [light|dark] [wifi] [busy [paused] [install]] [stopask] [stoptool] [choose] [pickfiles] [done] [stopped] [noadb[=working|failed]] [badusb] [stuck] [noperm] [zoom=<factor>] [scroll=<px>] [pick=<backup folder> [big=<file>]]
    // [read=<backup folder> [contacts|calls|calendar]] [size=<w>x<h>] [shot=<file.png>] [frames]" opens
    // straight on test data; delete, rename and copy open that dialog for the first backup; takeover opens the question before a restore; wifi opens its dialog; checked shows the chosen backup as checked; choose opens "Choose folders and files"; busy shows a job running; paused shows it paused; install shows it at the step that installs the helper app; stopask asks whether to stop it; stoptool asks whether to stop a running duplicate search; done and stopped show a backup that finished cleanly or was stopped; noadb shows adb missing; badusb shows a USB device Windows could not use; stuck shows a phone adb cannot talk to; noperm shows a phone this user may not open (no udev rule on Linux); pick= opens the file picker on a real folder; big= then shows one of its files large; read= opens the Read page on a real folder; intro opens the first-run steps; shot= saves a
    // picture of the window and closes; frames prints a line with the time of each frame drawn.
    // update=working|new|same|failed also shows that result of Check for updates.
    /// Returns the words it does not know.
    pub(crate) fn apply_fixture(&mut self, ctx: &egui::Context, spec: &str) -> Vec<String> {
        let mut unknown = Vec::new();
        for word in spec.split_whitespace() {
            match word {
                "privacy" => self.tab = Tab::Privacy,
                "keys" => self.tab = Tab::Keys,
                "never" => self.tab = Tab::Never,
                "license" => self.tab = Tab::License,
                "help" => self.tab = Tab::Help,
                _ if word.starts_with("intro") => {
                    self.intro = Some(word.get(6..).and_then(|n| n.parse().ok()).unwrap_or(0))
                }
                "worst" => self.load_fixture(Fixture::Worst),
                "empty" => self.load_fixture(Fixture::Empty),
                "one" => self.load_fixture(Fixture::One),
                "many" => self.load_fixture(Fixture::Many),
                "pixel" => self.load_fixture(Fixture::Pixel),
                "checked" => self.fixture_checked(),
                "restore" => self.tab = Tab::Restore,
                "transfer" => self.tab = Tab::Transfer,
                "history" => {
                    self.tab = Tab::Restore;
                    let b = self.backups.first().map(|b| b.path.clone());
                    self.choose(b.clone());
                    let run = |name: &str, how: &str, added: usize, replaced: usize| library::Run {
                        name: name.into(),
                        how: how.into(),
                        added: vec![(disk::BackupRel::fixed("files/a.jpg"), 0); added],
                        replaced: vec![
                            library::Replaced {
                                path: disk::BackupRel::fixed("files/a.jpg"),
                                size: 0,
                                sum: None,
                            };
                            replaced
                        ],
                        finished: true,
                        ..Default::default()
                    };
                    let runs = vec![
                        run("2026-09-02_191407", "USB or Wi-Fi", 4210, 0),
                        run("2026-10-14_082233", "MTP", 312, 6),
                        run("2026-11-10_143205", "USB or Wi-Fi", 57, 3),
                    ];
                    let pick = Some(runs[1].name.clone());
                    self.show_ask(Ask::History(b.unwrap_or_default(), runs, pick));
                }
                "delete" | "rename" | "copy" | "password" | "password-menu" | "unlock"
                | "recovery" => {
                    self.tab = Tab::Restore;
                    let b = self
                        .backups
                        .first()
                        .map(|b| b.path.clone())
                        .unwrap_or_default();
                    let into = self.backups.get(1).map(|b| b.path.clone());
                    self.show_ask(match word {
                        "delete" => Ask::Delete(b, 3),
                        "rename" => Ask::Rename(
                            b,
                            "Mum's old phone: before the reset".into(),
                            Some(
                                phone_backup::by_system!(
                                    "Windows does not allow that name.",
                                    "That name cannot be used."
                                )
                                .into(),
                            ),
                        ),
                        "password" => Ask::Password(b, PwStep::new()),
                        "password-menu" => Ask::Password(
                            b,
                            PwStep::Menu {
                                all: false,
                                pending: None,
                                recovery: false,
                                finish: None,
                            },
                        ),
                        "unlock" => Ask::Unlock(
                            b,
                            Default::default(),
                            Some("That password does not open this backup.".into()),
                            None,
                            false,
                            false,
                        ),
                        "recovery" => Ask::Recovery(
                            b,
                            "K7QF-M2XA-PL4D-RRTE-WB3N-C6HJ-ZS5V-GU2Y".to_string().into(),
                            false,
                        ),
                        _ => Ask::Copy(b, into),
                    });
                }
                "takeover" => {
                    self.tab = Tab::Restore;
                    let b = self.backups.first().map(|b| b.path.clone());
                    let plan = (
                        "R58M".into(),
                        b.unwrap_or_default(),
                        true,
                        false,
                        None,
                        [false; 4],
                    );
                    self.show_ask(Ask::TakeOver(plan, false, false));
                }
                "tools" => self.tab = Tab::Tools,
                _ if word.starts_with("tool=") => {
                    self.tool = word[5..].parse::<usize>().unwrap_or(0).min(TOOL_COUNT - 1)
                }
                "settings" => self.tab = Tab::Settings,
                "sound" => self.sound = true,
                _ if word.starts_with("update=") => {
                    self.update_working = word == "update=working";
                    self.update = match &word[7..] {
                            "new" => Some(Ok(Some("12.34.56".into()))),
                            "same" => Some(Ok(None)),
                            "failed" => Some(Err("Could not reach GitHub (curl: (28) Connection timed out after 30002 milliseconds). Check the internet connection, then try again.".into())),
                            _ => None,
                        };
                }
                "contrast" => {
                    self.contrast = Some(true);
                    apply_look(ctx, self.contrast, system_contrast());
                }
                _ if word.starts_with("lang=") => {
                    self.language = lang::LANGS
                        .iter()
                        .find(|l| l.code == &word[5..])
                        .map(|l| l.code);
                    lang::speak(self.language);
                }
                "light" => ctx.set_theme(egui::Theme::Light),
                "dark" => ctx.set_theme(egui::Theme::Dark),
                "wifi" => {
                    self.wifi_open = true;
                    self.qr = qrcodegen::QrCode::encode_text(
                        &phone::qr_code().2,
                        qrcodegen::QrCodeEcc::Medium,
                    )
                    .ok();
                }
                "choose" => self.choosing = true,
                "pickfiles" => self.open_phone_picker(),
                "stopask" => (self.confirm_close, self.stop_only) = (true, true),
                "paused" => {
                    self.cancel.pause(true);
                    self.paused_at = Some(Instant::now());
                }
                "stoptool" => (self.tool_busy, self.stop_tool) = (Some("dupes"), true),
                "badusb" => self.phones = Some(vec![Phone::UsbFailed]),
                "stuck" => self.phones = Some(vec![Phone::Stuck]),
                "noperm" => self.phones = Some(vec![Phone::NoPermission]),
                _ if word.starts_with("noadb") => {
                    self.adb_ok = false;
                    self.adb_working = word == "noadb=working";
                    if word == "noadb=failed" {
                        self.adb_err = Some(r"Cannot save to C:\Users\Bartholomew Fitzgerald\AppData\Local\Phone Backup\tools: Access is denied. (os error 5). Move this app to a folder you can change, such as your Desktop, then try again.".into());
                    }
                }
                "report=working" => self.report_working = true,
                "report=failed" => {
                    self.report_err = Some("The phone did not answer. Check that it is still connected, then try again.".into());
                }
                "busy" => {
                    self.busy.store(true, Ordering::Relaxed);
                    if self.tab != Tab::Backup {
                        self.job = Job::Restore;
                    }
                    self.status = "Copying 48,213 of 128,456 files…".into();
                    self.now = r"/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/VID-20240817-WA0007.mp4".into();
                    self.fraction = Some(0.375);
                    self.progress_from = Instant::now() - Duration::from_secs(431);
                    self.timed = true;
                    self.tiles = Some((
                        [19_200_000_000, 0, 0, 0, 0, 0],
                        [
                            31_400_000_000,
                            9_800_000_000,
                            0,
                            1_200_000_000,
                            2_600_000_000,
                            3_100_000_000,
                        ],
                    ));
                }
                "install" => self.status = phone::HELPER_INSTALLING.into(),
                "done" if self.tab != Tab::Backup => {
                    self.restore_msg = Some(Ok((
                        "Copied 1,093 files back to the phone. 47,120 files were already there."
                            .into(),
                        0,
                    )));
                    self.restore_report = Some(self.dest.join("restore-report.txt"));
                }
                "stopped" if self.tab != Tab::Backup => {
                    self.restore_msg = Some(Err(
                        "You stopped the restore. Files copied so far stay on the phone.".into(),
                    ));
                    self.stopped_at = Some(0.62);
                }
                "done" => {
                    self.result = Some(Ok(vec![Summary {
                        name: "Phone".into(),
                        root: self.dest.clone(),
                        files: 128_456,
                        copied: 1_093,
                        errors: vec![],
                        data: vec![("Contacts", Kept::Saved), ("Messages", Kept::Saved)],
                        notes: vec![],
                        problems: vec![],
                        full: true,
                        pick: Pick::default(),
                        report_saved: true,
                    }]));
                }
                "stopped" => {
                    self.result = Some(Err(job::JobError::Stopped.into()));
                    self.stopped_at = Some(0.62);
                    self.tiles = Some((
                        [31_400_000_000, 2_100_000_000, 0, 0, 0, 0],
                        [
                            31_400_000_000,
                            9_800_000_000,
                            0,
                            1_200_000_000,
                            2_600_000_000,
                            3_100_000_000,
                        ],
                    ));
                }
                _ if word.starts_with("zoom=") => {
                    self.auto_zoom = None;
                    ctx.set_zoom_factor(word[5..].parse().unwrap_or(1.0))
                }
                _ if word.starts_with("pick=") => {
                    self.open_picker(ctx, word[5..].into(), PickFor::Restore)
                }
                _ if word.starts_with("big=") => self.show_big(word[4..].into(), word[4..].into()),
                "sell" => {
                    self.open_sell_page();
                    if let Some(sell) = &mut self.sell {
                        sell.show(Ok(phone_backup::sell::Facts {
                            backup: None,
                            accounts: None,
                            sim: Some(true),
                            card: Some(true),
                            reset: "Settings, General management, Reset, Factory data reset",
                        }));
                    }
                }
                "oldtexts" => self.old_texts = 12,
                _ if word.starts_with("space=") => self.show_space(&word[6..]),
                _ if word.starts_with("contacts=") => self.show_people(&word[9..]),
                _ if word.starts_with("texts=") => self.show_texts(&word[6..]),
                _ if word.starts_with("read=") => {
                    if let Ok(book) = export::book_as_of(Path::new(&word[5..]), None) {
                        self.reading = Some(Reading::new("Test backup".into(), book));
                        self.tab = Tab::Read;
                    }
                }
                _ if word.starts_with("photos=") => {
                    let found =
                        phone_backup::gallery::gallery(Path::new(&word[7..]), None, &|_| {});
                    if let (Ok(found), Some(today)) = (found, phone_backup::gallery::today()) {
                        self.photos =
                            Some(Photos::new(ctx, "Test backup".into(), found, today, false));
                        self.tab = Tab::Photos;
                    }
                }
                // search=<folder of backups>|<words, joined with +>
                _ if word.starts_with("search=") => {
                    let (folder, typed) = word[7..].split_once('|').unwrap_or((&word[7..], ""));
                    let typed = typed.replace('+', " ");
                    let words = phone_backup::search::Words::of(&typed);
                    self.backups = library::saved_backups(Path::new(folder));
                    let backups: Vec<_> = self
                        .backups
                        .iter()
                        .map(|b| (b.path.clone(), b.name.clone()))
                        .collect();
                    let found = phone_backup::search::search(&backups, &words, &|_| {});
                    self.tab = Tab::Search;
                    self.search = Some(Search::found(typed, words, found));
                }
                "onthisday" => {
                    if let Some(p) = &mut self.photos {
                        p.look_back(phone_backup::gallery::today());
                    }
                }
                "contacts" | "calls" | "calendar" => {
                    if let Some(r) = &mut self.reading {
                        r.part = match word {
                            "contacts" => Part::Contacts,
                            "calls" => Part::Calls,
                            _ => Part::Calendar,
                        };
                        r.refilter();
                    }
                }
                _ if word.starts_with("shot=") => self.shot = Some(word[5..].into()),
                "frames" => self.frames = true,
                _ if word.starts_with("size=") => {
                    if let Some((w, h)) = word[5..].split_once('x')
                        && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(w, h)));
                    }
                }
                _ if word.starts_with("scroll=") => self.scroll = word[7..].parse().ok(),
                _ => unknown.push(word.to_string()),
            }
        }
        unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        )
    }

    /// One frame in which Esc is pressed, with the page's Esc handled after the dialogs.
    fn esc_frame(app: &mut App, dialog_was_open: bool) {
        let ctx = app.ctx.clone();
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let input = egui::RawInput {
            events: vec![esc],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.esc_after_dialogs(ui.ctx(), dialog_was_open));
        out.textures_delta.clear();
    }

    #[test]
    fn esc_that_closes_a_dialog_leaves_the_page_where_it_is() {
        // No file dialog from a test beside this one may count as open.
        let _alone = crate::jobs::FILE_DIALOG_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut app = app();
        app.tab = Tab::Privacy;
        esc_frame(&mut app, true);
        assert!(app.tab == Tab::Privacy);

        app.stop_tool = true;
        assert!(app.dialog_open());
        esc_frame(&mut app, false);
        assert!(app.tab == Tab::Privacy);

        app.stop_tool = false;
        esc_frame(&mut app, false);
        assert!(app.tab == Tab::Settings);
    }

    #[test]
    fn a_tool_number_too_big_shows_the_last_tool() {
        let mut app = app();
        let ctx = app.ctx.clone();
        app.apply_fixture(&ctx, "tool=99");
        assert_eq!(app.tool, TOOL_COUNT - 1);
    }

    #[test]
    fn unknown_words_are_reported_and_change_nothing() {
        let mut app = app();
        let ctx = app.ctx.clone();
        assert_eq!(app.apply_fixture(&ctx, "scroll=40 wat"), ["wat"]);
        assert_eq!(app.scroll, Some(40.0));
    }

    #[test]
    fn made_up_backups_start_no_job() {
        let mut app = app();
        app.load_fixture(Fixture::One);
        assert!(!app.begin(Job::Delete));
        assert!(!app.running());
    }
}
