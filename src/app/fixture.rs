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
    pub(crate) fn load_fixture(&mut self, f: Fixture) {
        self.fixture = f;
        let adb_folders_for = |files: &[(String, u64)]| FolderList {
            names: files
                .iter()
                .map(|(p, _)| p.split_once('/').map_or("", |(top, _)| top).to_string())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            partial: false,
        };
        let saved = |name: &str, files: bool, apps: bool, age: Option<u64>| library::Saved {
            path: PathBuf::from(format!(
                r"C:\fixture\{name}_R5CT{:04X}",
                age.unwrap_or(7) * 31
            )),
            name: name.into(),
            files,
            older_files: false,
            apps,
            personal: [files; 4],
            age_days: age,
            // A size not added up yet, on the backup of unknown date.
            bytes: age.map(|a| 2_147_483_648 + a * 937_000_123),
            password: false,
            open: false,
            unfinished: false,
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
        self.backups_dir = None;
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
                // One with its password typed, one still locked.
                (self.backups[0].password, self.backups[0].open) = (true, true);
                self.backups[1].password = true;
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
                    gaps: vec![
                        "The phone refused the helper app. On some phones, turn on \"Install via USB\" in Developer options, then try again.".into(),
                        "Some messages may be missing. Android can hide messages from backups, such as recent one-time codes, without saying so.".into(),
                    ],
                    notes: vec![],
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
                let list: Vec<(String, u64)> = [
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
                self.adb_folders = Some((
                    "Redmi Note 13 Pro+ 5G-serial".into(),
                    Some(Ok(adb_folders_for(&list))),
                ));
                self.sizes = Some((
                    "Redmi Note 13 Pro+ 5G-serial".into(),
                    Some(Measured {
                        files: Some(list.into()),
                        apps: 21_400_000_000,
                    }),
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
                self.free_pick = Some((
                    self.backups[0].path.clone(),
                    Arc::new([root.join("x")].into()),
                ));
            }
            Fixture::Empty => {
                self.phones = Some(Vec::new());
                self.backups.clear();
            }
            Fixture::One => {
                self.phones = Some(vec![Phone::Mtp {
                    name: "Jo".into(),
                    serial: None,
                }]);
                self.backups = vec![saved("Jo", true, false, Some(1))];
                let tops = ["", "DCIM", "Download", "Music", "WhatsApp"];
                self.mtp_folders = Some((
                    "Jo".into(),
                    None,
                    Some(Ok(FolderList {
                        names: tops.iter().map(|s| s.to_string()).collect(),
                        partial: false,
                    })),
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
                let list: Vec<(String, u64)> = [
                    ("DCIM/Camera/a.jpg", 31_400_000_000),
                    ("DCIM/Camera/a.mp4", 11_200_000_000),
                    ("Music/a.mp3", 2_100_000_000),
                    ("Documents/a.pdf", 3_500_000_000),
                    ("Download/a.zip", 3_100_000_000),
                ]
                .iter()
                .map(|(p, s)| (p.to_string(), *s))
                .collect();
                self.adb_folders = Some((
                    "Pixel 8 Pro-serial".into(),
                    Some(Ok(adb_folders_for(&list))),
                ));
                self.sizes = Some((
                    "Pixel 8 Pro-serial".into(),
                    Some(Measured {
                        files: Some(list.into()),
                        apps: 4_300_000_000,
                    }),
                ));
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
                self.adb_folders = Some((
                    "MiTV AYFR0-serial".into(),
                    Some(Ok(FolderList {
                        names: ["DCIM".to_string(), "Download".to_string()].into(),
                        partial: false,
                    })),
                ));
            }
        }
        self.chosen = self.backups.first().map(|b| b.path.clone());
        self.preview = None;
        if f != Fixture::Real {
            self.scanned = self.dest.clone();
            self.backups_dir = Some(self.scanned.clone());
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
        let mut rows = None;
        self.preview = first_adb.zip(self.chosen.clone()).map(|(serial, path)| {
            let plan = (serial, path, true, true, None, [true; 4]);
            if pixel {
                rows = Some((plan.clone(), checked_rows()));
                return (plan, Ok("Files: will copy 6,212 files (2.1 GB) to the phone. 1,284 files already on the phone will be skipped; nothing is replaced.\nApps: will install 38 of 40. The rest are already on the phone.".into()));
            }
            rows = Some((plan.clone(), checked_rows()));
            (plan, Ok("Files: will copy 128,456 files (214.7 GB) to the phone. 1,284 files already on the phone will be skipped; nothing is replaced. This phone has no SD card named 3A1F-0C2B or 9C33-6BD5, so those files cannot be restored.\nApps: will install 212 of 214, for example com.northwindindustries.holdings.expensereports.enterprise, com.whatsapp, org.mozilla.firefox. The rest are already on the phone.".into()))
        });
        self.rows = rows;
    }
}

/// The kinds a check of an ordinary backup lists.
#[cfg(any(debug_assertions, test))]
fn checked_rows() -> Vec<restore::Row> {
    let row = |kind, part, in_backup, already, bytes, examples: &[&str]| restore::Row {
        kind,
        part,
        in_backup,
        already,
        add: in_backup - already,
        bytes,
        examples: examples.iter().map(|e| e.to_string()).collect(),
    };
    let names = restore::PERSONAL;
    vec![
        row(
            "Files",
            restore::Part::Files,
            7_496,
            1_284,
            Some(2_100_000_000),
            &[
                "DCIM/Camera/PXL_20240817_183455123.NIGHT.jpg",
                "Download/invoice.pdf",
                "Music/a.mp3",
            ],
        ),
        row(
            "Apps",
            restore::Part::Apps,
            40,
            2,
            None,
            &["com.whatsapp", "org.mozilla.firefox"],
        ),
        row(
            names[0],
            restore::Part::Personal(0),
            312,
            300,
            None,
            &["Ana", "Ben", "Chitra"],
        ),
        row(
            names[1],
            restore::Part::Personal(1),
            2_041,
            0,
            None,
            &["+91 98765 43210"],
        ),
        row(
            names[2],
            restore::Part::Personal(2),
            88,
            0,
            None,
            &["Dentist", "Meera's birthday"],
        ),
        row(
            names[3],
            restore::Part::Personal(3),
            14_220,
            0,
            None,
            &["+91 98765 43210"],
        ),
    ]
}

#[cfg(any(debug_assertions, test))]
impl App {
    // PB_FIXTURE="worst|empty|one|many|pixel [restore] [checked|refused] [transfer] [tools] [tool=<0-6>] [history] [settings] [sound] [privacy] [license] [intro[=<step>]]
    // [delete|rename|copy|password|password-menu|unlock|recovery] [takeover] [light|dark] [wifi] [busy [paused] [install]] [stopask] [stoptool] [choose] [pickfiles] [done] [stopped] [noadb[=working|failed|blocked|slow]] [badusb] [stuck] [noperm] [zoom=<factor>] [scroll=<px>] [pick=<backup folder> [big=<file>]]
    // [read=<backup folder> [contacts|calls|calendar]] [size=<w>x<h>] [shot=<file.png>] [frames]" opens
    // straight on test data; delete, rename and copy open that dialog for the first backup; takeover opens the question before a restore; wifi opens its dialog; checked shows the chosen backup as checked; refused, as checked and not fitting the phone; choose opens "Choose folders and files"; busy shows a job running; paused shows it paused; install shows it at the step that installs the helper app; stopask asks whether to stop it; stoptool asks whether to stop a running duplicate search; done and stopped show a backup that finished cleanly or was stopped; noadb shows adb missing (working: getting it, failed: the download failed, blocked: it is there but cannot start, slow: it is there but did not answer); badusb shows a USB device Windows could not use; stuck shows a phone adb cannot talk to; noperm shows a phone this user may not open (no udev rule on Linux); pick= opens the file picker on a real folder; big= then shows one of its files large; read= opens the Read page on a real folder; intro opens the first-run steps; shot= saves a
    // picture of the window and closes; frames prints a line with the time of each frame drawn.
    // update=working|new|same|failed also shows that result of Check for updates.
    /// Returns the words it does not know.
    pub(crate) fn apply_fixture(&mut self, ctx: &egui::Context, spec: &str) -> Vec<String> {
        let mut unknown = Vec::new();
        for word in spec.split_whitespace() {
            match word {
                "privacy" => self.tab = Tab::Privacy,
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
                "refused" => {
                    self.fixture_checked();
                    if let Some((_, said)) = &mut self.preview {
                        *said = Err("Not enough room on the phone: this needs 214.7 GB, and 9.1 GB is free. Nothing was changed.".into());
                    }
                }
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
                    let now = Instant::now();
                    self.paused_at = Some(now);
                    self.pace.pause(now);
                }
                "stoptool" => (self.tool_busy, self.stop_tool) = (Some("dupes"), true),
                "badusb" => self.phones = Some(vec![Phone::UsbFailed]),
                "stuck" => self.phones = Some(vec![Phone::Stuck]),
                "noperm" => self.phones = Some(vec![Phone::NoPermission]),
                _ if word.starts_with("noadb") => {
                    self.adb_working = word == "noadb=working";
                    self.adb_err = None;
                    self.adb = match word {
                        "noadb=blocked" => {
                            phone::AdbState::CannotStart("Access is denied. (os error 5)".into())
                        }
                        "noadb=slow" => phone::AdbState::TooSlow,
                        _ => phone::AdbState::Missing,
                    };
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
                    let now = Instant::now();
                    self.progress_from = now - Duration::from_secs(431);
                    self.timed = true;
                    let total = [
                        31_400_000_000,
                        9_800_000_000,
                        0,
                        1_200_000_000,
                        2_600_000_000,
                        3_100_000_000,
                    ];
                    let done = [19_200_000_000, 0, 0, 0, 0, 0];
                    self.tiles = Some((done, total));
                    self.moved = self.tiles;
                    self.settled = settled([Kept::Saved; 4]);
                    self.pace.clear();
                    self.pace.see(
                        Some(([0; 6], total)),
                        self.fraction,
                        now - Duration::from_secs(431),
                    );
                    self.pace.see(
                        Some(([9_600_000_000, 0, 0, 0, 0, 0], total)),
                        self.fraction,
                        now - Duration::from_secs(200),
                    );
                    self.pace.see(Some((done, total)), self.fraction, now);
                    if let Some(at) = self.paused_at {
                        self.pace.pause(at);
                    }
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
                    self.onto = true;
                    self.asked_back = vec![restore::Part::Files, restore::Part::Personal(0)];
                }
                "done" => {
                    self.settled = settled([Kept::Saved; 4]);
                    self.result = Some(Ok(vec![Summary {
                        name: "Phone".into(),
                        root: self.dest.clone(),
                        files: 128_456,
                        copied: 1_093,
                        errors: vec![],
                        data: vec![("Contacts", Kept::Saved), ("Messages", Kept::Saved)],
                        gaps: vec![],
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
                    self.settled = settled([Kept::Saved; 4]);
                    self.moved = Some((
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
                _ if word.starts_with("pick=") => self.open_picker(ctx, word[5..].into(), false),
                _ if word.starts_with("big=") => self.show_big(word[4..].into(), word[4..].into()),
                _ if word.starts_with("read=") => {
                    if let Ok(book) = export::book_as_of(Path::new(&word[5..]), None) {
                        self.reading = Some(Reading::new("Test backup".into(), book));
                        self.tab = Tab::Read;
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

/// Every kind of personal data as a backup is done with it.
fn settled(kept: [Kept; 4]) -> Vec<backup::Settled> {
    let all = kept.into_iter().enumerate();
    all.map(|(kind, kept)| backup::Settled {
        kind,
        kept,
        gap: false,
    })
    .collect()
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
        let _alone = crate::jobs::FILE_DIALOG_TESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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
    fn adb_test_data_shows_each_state() {
        for (words, state, working, err) in [
            ("noadb", phone::AdbState::Missing, false, false),
            ("noadb=working", phone::AdbState::Missing, true, false),
            ("noadb=failed", phone::AdbState::Missing, false, true),
            (
                "noadb=blocked",
                phone::AdbState::CannotStart("Access is denied. (os error 5)".into()),
                false,
                false,
            ),
            ("noadb=slow", phone::AdbState::TooSlow, false, false),
        ] {
            let mut app = app();
            let ctx = app.ctx.clone();
            assert!(app.apply_fixture(&ctx, words).is_empty());
            assert_eq!(app.adb, state, "{words}");
            assert_eq!(app.adb_working, working, "{words}");
            assert_eq!(app.adb_err.is_some(), err, "{words}");
        }
    }

    #[test]
    fn unknown_words_are_reported_and_change_nothing() {
        let mut app = app();
        let ctx = app.ctx.clone();
        assert_eq!(app.apply_fixture(&ctx, "scroll=40 wat"), ["wat"]);
        assert_eq!(app.scroll, Some(40.0));
    }

    #[test]
    fn busy_test_data_shows_a_time_left() {
        let mut app = app();
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "busy").is_empty());

        let left = app.time_left_now();
        assert!(
            left.as_deref().is_some_and(|s| s.contains("min left")),
            "{left:?}"
        );
    }

    #[test]
    fn paused_test_data_is_paused_in_either_order() {
        for words in ["paused busy", "busy paused"] {
            let mut app = app();
            let ctx = app.ctx.clone();
            assert!(app.apply_fixture(&ctx, words).is_empty());

            assert_eq!(app.time_left_now().as_deref(), Some("Paused"), "{words}");
            assert!(app.pace.is_paused(), "{words}");
        }
    }

    #[test]
    fn made_up_backups_start_no_job() {
        let mut app = app();
        app.load_fixture(Fixture::One);
        assert!(!app.begin(Job::Delete));
        assert!(!app.running());
    }

    #[test]
    fn the_usb_debugging_test_data_has_the_folder_list_of_its_sizes() {
        for (fixture, serial) in [
            ("pixel", "Pixel 8 Pro-serial"),
            ("worst", "Redmi Note 13 Pro+ 5G-serial"),
            ("many", "MiTV AYFR0-serial"),
        ] {
            let mut app = app();
            let ctx = app.ctx.clone();
            assert!(app.apply_fixture(&ctx, fixture).is_empty());

            let Some((s, Some(Ok(list)))) = &app.adb_folders else {
                panic!("{fixture}: no folder list: {:?}", app.adb_folders);
            };
            assert_eq!(s, serial, "{fixture}");
            assert!(
                !list.names.is_empty() && !list.partial,
                "{fixture}: {list:?}"
            );
        }
    }
}
