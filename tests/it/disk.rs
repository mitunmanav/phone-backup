//! Staged writes and folder walks together, as a backup uses them.

use crate::common::{folder, put};
use phone_backup::disk::{Staged, walk};
use std::fs;

#[test]
fn an_unfinished_copy_is_never_listed_and_the_old_file_survives() {
    let root = folder();
    put(root.path(), &[("files/DCIM/a.jpg", "old")]);
    let dest = root.path().join("files/DCIM/a.jpg");

    let staged = Staged::new(&dest).unwrap();
    fs::write(staged.path(), "ne").unwrap(); // stopped halfway
    let during = walk(root.path(), |_| false);
    drop(staged);

    let rels: Vec<_> = during.files.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(rels, ["files/DCIM/a.jpg"]);
    assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
    assert_eq!(walk(root.path(), |_| false).files.len(), 1);
}

#[cfg(windows)]
#[test]
fn an_unpackaged_test_run_is_not_the_store_version() {
    assert!(!phone_backup::disk::is_packaged());
}

#[test]
fn two_names_of_one_file_have_one_identity_and_a_copy_has_its_own() {
    let root = folder();
    put(
        root.path(),
        &[("files/a.jpg", "same"), ("files/c.jpg", "same")],
    );
    let (a, b, c) = (
        root.path().join("files/a.jpg"),
        root.path().join("files/b.jpg"),
        root.path().join("files/c.jpg"),
    );
    phone_backup::disk::link(&a, &b).unwrap();

    let id = phone_backup::disk::file_id;
    assert_eq!(id(&a).unwrap(), id(&b).unwrap());
    assert_ne!(id(&a).unwrap(), id(&c).unwrap());
    assert!(id(&root.path().join("files/gone.jpg")).is_err());
}

/// The lock another computer's run leaves in the backup folder `root`, taken a minute ago.
fn locked_elsewhere(root: &std::path::Path) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(
        root.join(".phone-backup-lock.part"),
        format!(
            "Phone Backup is using this backup folder.\npid 4242\ncomputer OTHER-PC-7\nsince {}\n",
            now - 60
        ),
    )
    .unwrap();
}

/// Every job that changes a backup waits while another computer's run holds its folder.
#[test]
fn a_job_that_changes_a_backup_waits_while_another_computer_holds_it() {
    use phone_backup::{export, library, password, tools};
    let refused = |what: &str, said: Result<String, String>| {
        let err = said.expect_err(what);
        assert!(err.contains("OTHER-PC-7"), "{what}: {err}");
    };
    let dir = folder();
    let root = dir.path().join("Pixel");
    put(
        &root,
        &[
            ("files/DCIM/a.jpg", "photo"),
            ("data/contacts.vcf", "BEGIN:VCARD\nFN:A\nTEL:1\nEND:VCARD\n"),
        ],
    );
    phone_backup::backup::update_sums(&root, &[], &[root.join("files/DCIM/a.jpg")], &|_| {})
        .unwrap();
    locked_elsewhere(&root);

    refused(
        "set a password",
        password::set_password(&root, "pw", password::Scope::Data).map(|()| String::new()),
    );
    refused(
        "export",
        export::export(&root, &|_| {}).map_err(String::from),
    );
    refused(
        "rename",
        library::rename_backup(&root, "Mum").map(|_| String::new()),
    );
    refused("merge contacts", tools::merge_contacts(&root));
    refused("unmerge contacts", tools::unmerge_contacts(&root));
    refused(
        "delete copies",
        tools::delete_copies(&root, &[]).map_err(String::from),
    );
    refused(
        "HEIC to JPG",
        tools::heic_to_jpg(&root, &|_| {}).map_err(String::from),
    );
    assert!(root.exists());
    assert!(!root.join("exports").exists());

    // Free again, a rename takes the lock along and leaves none behind.
    fs::remove_file(root.join(".phone-backup-lock.part")).unwrap();
    let renamed = library::rename_backup(&root, "Mum").unwrap();
    assert!(!renamed.join(".phone-backup-lock.part").exists());
}

/// On the CI drive jobs, which put the temporary folder on a drive of the kind `PB_DRIVE_FS`
/// names: only a FAT32 drive is too small for a file of 4 GB, FAT32 and exFAT keep times as FAT
/// does, the drives Windows also uses count a name's length as Windows does, and FAT and exFAT
/// ignore letter case. Anywhere else there is nothing to check.
#[cfg(target_os = "linux")]
#[test]
fn the_drive_under_the_temporary_folder_is_told_apart() {
    let Ok(kind) = std::env::var("PB_DRIVE_FS") else {
        return;
    };
    let tmp = std::env::temp_dir();
    let at = tmp.join("not/made/yet");

    assert_eq!(phone_backup::disk::is_fat32(&tmp), kind == "vfat", "{kind}");
    assert_eq!(phone_backup::disk::is_fat32(&at), kind == "vfat", "{kind}");
    // ntfs-3g is a FUSE drive, which does not say its kind itself: it is found, and is exact.
    let fat = ["vfat", "exfat"].contains(&kind.as_str());
    assert_eq!(phone_backup::disk::is_fat(&tmp), fat, "{kind}");
    let count = match kind.as_str() {
        "btrfs" => phone_backup::disk::NameCount::Bytes,
        _ => phone_backup::disk::NameCount::Utf16,
    };
    assert_eq!(phone_backup::disk::name_count(&tmp), count, "{kind}");
    assert_eq!(phone_backup::disk::ignores_case(&tmp), fat, "{kind}");
}

/// Timing runs: `cargo speed`. This one counts bytes, not seconds: how much a job writes to the
/// drive for each byte it saves, which is what wears an SSD.
#[cfg(windows)]
mod speed {
    use crate::common::{FakeMtp, FakePhone, back_up, files_only};
    use phone_backup::backup::{Pick, adb_backup, mtp_backup, verify};
    use phone_backup::job::Msg;
    use phone_backup::password::{Scope, forget, protect, set_password, unprotect};
    use phone_backup::restore::restore_files;
    use std::fs::{self, File};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tempfile::TempDir;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS,
    };

    const MB: f64 = 1_000_000.0;

    fn quiet(_: Msg) {}

    /// Bytes and writes so far: what this process asked Windows to write, and what Windows sent
    /// to the drive, for any program. The second holds the file system's own records too.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Written {
        asked: (u64, u64),
        drive: (u64, u64),
    }

    /// The drive the backups go to, asked how much was written to it.
    struct Meter {
        dir: PathBuf,
        drive: File,
    }

    impl Meter {
        /// Backups go in `PB_WRITES_DIR`, on a drive nothing else writes to while this runs, or
        /// in the temporary folder.
        fn new() -> Meter {
            let dir =
                std::env::var_os("PB_WRITES_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
            let letter: String = dir.to_string_lossy().chars().take(2).collect();
            let drive = File::options()
                .access_mode(0)
                .share_mode(3)
                .open(format!(r"\\.\{letter}"))
                .expect("PB_WRITES_DIR starts with a drive letter");
            Meter { dir, drive }
        }

        fn folder(&self) -> TempDir {
            tempfile::tempdir_in(&self.dir).unwrap()
        }

        fn now(&self) -> Written {
            let mut mine = IO_COUNTERS::default();
            // SAFETY: the handle is this process's own, and `mine` outlives the call.
            assert_ne!(
                unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut mine) },
                0
            );
            let mut all = DISK_PERFORMANCE::default();
            let mut got = 0;
            // SAFETY: the handle is open, `all` is as long as the length given with it, and
            // the call is not overlapped.
            let ok = unsafe {
                DeviceIoControl(
                    self.drive.as_raw_handle(),
                    IOCTL_DISK_PERFORMANCE,
                    std::ptr::null(),
                    0,
                    (&raw mut all).cast(),
                    size_of::<DISK_PERFORMANCE>() as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
            Written {
                asked: (mine.WriteTransferCount, mine.WriteOperationCount),
                drive: (all.BytesWritten as u64, u64::from(all.WriteCount)),
            }
        }

        /// Waits until nothing was written to the drive for 8 seconds: Windows writes the file
        /// system's records a few seconds after a job. Gives up after a minute and a half.
        fn settled(&self) -> Written {
            let mut last = self.now();
            let mut still = 0;
            for _ in 0..90 {
                std::thread::sleep(Duration::from_secs(1));
                let now = self.now();
                still = if now.drive == last.drive {
                    still + 1
                } else {
                    0
                };
                last = now;
                if still == 8 {
                    break;
                }
            }
            last
        }

        /// Runs `job`, which saves `new` bytes, and prints what it wrote.
        fn count<T>(&self, name: &str, new: usize, job: impl FnOnce() -> T) -> T {
            let before = self.settled();
            let done = job();
            let after = self.settled();
            let asked = (after.asked.0 - before.asked.0) as f64;
            let drive = (after.drive.0 - before.drive.0) as f64;
            let times = |bytes: f64| match new {
                0 => "-".to_string(),
                _ => format!("{:.3}x", bytes / new as f64),
            };
            println!(
                "writes: {name}: new {:.3} MB; app {:.3} MB {} in {}; drive {:.3} MB {} in {}",
                new as f64 / MB,
                asked / MB,
                times(asked),
                after.asked.1 - before.asked.1,
                drive / MB,
                times(drive),
                after.drive.1 - before.drive.1,
            );
            done
        }
    }

    /// `len` bytes that no drive can shrink, other ones for each `seed`.
    fn noise(seed: u64, len: usize) -> Vec<u8> {
        let mut x = (seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut out = Vec::with_capacity(len + 8);
        while out.len() < len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            out.extend_from_slice(&x.to_le_bytes());
        }
        out.truncate(len);
        out
    }

    /// Made-up files: a name, how many, and the size of each.
    const SETS: [(&str, usize, usize); 3] = [
        ("5,000 files of 8 KB", 5_000, 8_000),
        ("100 photos of 3 MB", 100, 3_000_000),
        ("1 video of 300 MB", 1, 300_000_000),
    ];

    fn at(i: usize) -> String {
        format!("DCIM/D{:02}/IMG_{i:06}.jpg", i / 1000)
    }

    fn fill(phone: &FakePhone, many: usize, len: usize) {
        for i in 0..many {
            phone.put(&format!("/sdcard/{}", at(i)), noise(i as u64, len));
        }
    }

    /// A backup in `dest` of a phone with one small file, protected with a password.
    fn protected(phone: &FakePhone, dest: &Path) -> PathBuf {
        phone.put("/sdcard/DCIM/first.jpg", "first");
        let root = back_up(phone, dest);
        set_password(&root, "pw", Scope::All).unwrap();
        protect(&root, &quiet).unwrap();
        root
    }

    #[test]
    #[ignore = "timing run"]
    fn bytes_written_by_backups_over_usb_debugging() {
        let meter = Meter::new();
        meter.count("nothing at all, for 10 s", 0, || {
            std::thread::sleep(Duration::from_secs(10));
        });
        for (set, many, len) in SETS {
            let phone = FakePhone::new();
            fill(&phone, many, len);
            let dest = meter.folder();
            let root = meter.count(&format!("{set}, first backup"), many * len, || {
                back_up(&phone, dest.path())
            });
            meter.count(&format!("{set}, again, nothing changed"), 0, || {
                back_up(&phone, dest.path())
            });
            let changed = many.div_ceil(20);
            for i in 0..changed {
                let path = format!("/sdcard/{}", at(i));
                phone.put_at(&path, noise(i as u64 + 1_000_000, len), 1_800_000_000);
            }
            meter.count(&format!("{set}, {changed} changed"), changed * len, || {
                back_up(&phone, dest.path())
            });
            meter.count(&format!("{set}, Verify"), 0, || {
                verify(&root, &quiet).unwrap()
            });
            meter.count(&format!("{set}, restore"), 0, || {
                restore_files(&FakePhone::new(), &root, None, None, false, &quiet).unwrap()
            });
        }
    }

    #[test]
    #[ignore = "timing run"]
    fn bytes_written_with_a_password() {
        let meter = Meter::new();
        for (set, many, len) in SETS {
            let phone = FakePhone::new();
            let dest = meter.folder();
            let root = protected(&phone, dest.path());
            fill(&phone, many, len);
            meter.count(&format!("{set}, password, backup"), many * len, || {
                back_up(&phone, dest.path())
            });
            meter.count(&format!("{set}, password, restore"), 0, || {
                restore_files(&FakePhone::new(), &root, None, None, false, &quiet).unwrap()
            });
            meter.count(&format!("{set}, password off"), many * len, || {
                unprotect(&root, &quiet).unwrap();
            });
            set_password(&root, "pw", Scope::All).unwrap();
            meter.count(&format!("{set}, password on"), many * len, || {
                protect(&root, &quiet).unwrap();
            });
            forget(&root);
        }
    }

    #[test]
    #[ignore = "timing run"]
    fn bytes_written_in_file_transfer_mode() {
        let meter = Meter::new();
        for (set, many, len) in SETS {
            for password in [false, true] {
                let phone = FakeMtp::new(&["Internal shared storage"]);
                phone.put(0, &[("DCIM/first.jpg", "first")]);
                let dest = meter.folder();
                let run = || {
                    let s = mtp_backup(dest.path(), &files_only(), &quiet).unwrap();
                    assert!(s.errors.is_empty(), "{:?}", s.errors);
                    (s.root, s.copied)
                };
                let (root, _) = run();
                if password {
                    set_password(&root, "pw", Scope::All).unwrap();
                    protect(&root, &quiet).unwrap();
                }
                for i in 0..many {
                    let path = phone.storage(0).join(at(i));
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, noise(i as u64, len)).unwrap();
                }
                let how = if password { ", password" } else { "" };
                let (_, copied) =
                    meter.count(&format!("{set}, File transfer{how}"), many * len, run);
                assert_eq!(copied, many);
                forget(&root);
            }
        }
    }

    /// The least 5,000 files of 8 KB can cost this drive with nothing of the app around them:
    /// written plainly, then written beside, flushed one by one and renamed, as a backup must so
    /// that a power cut leaves no half file under a real name.
    #[test]
    #[ignore = "timing run"]
    fn bytes_written_for_small_files_without_the_app() {
        let (_, many, len) = SETS[0];
        let meter = Meter::new();
        for (safely, how) in [(false, "written plainly"), (true, "flushed and renamed")] {
            let dest = meter.folder();
            meter.count(&format!("floor, 5,000 files, {how}"), many * len, || {
                for i in 0..many {
                    let to = dest.path().join(at(i));
                    fs::create_dir_all(to.parent().unwrap()).unwrap();
                    let bytes = noise(i as u64, len);
                    match safely {
                        true => phone_backup::disk::write_whole(&to, &bytes).unwrap(),
                        false => fs::write(to, bytes).unwrap(),
                    }
                }
            });
        }
    }

    /// The everyday case: a backup that already holds many files gains one photo, then one of
    /// its files changes.
    #[test]
    #[ignore = "timing run"]
    fn bytes_written_when_a_big_backup_gains_one_photo() {
        const PHOTO: usize = 3_000_000;
        let meter = Meter::new();
        for (many, password) in [(1_000, false), (20_000, false), (20_000, true)] {
            let phone = FakePhone::new();
            let dest = meter.folder();
            for i in 0..many {
                phone.put(&format!("/sdcard/{}", at(i)), format!("photo {i}"));
            }
            let root = if password {
                protected(&phone, dest.path())
            } else {
                back_up(&phone, dest.path())
            };
            let how = if password { ", password" } else { "" };
            meter.count(&format!("backup of {many}{how}, nothing new"), 0, || {
                back_up(&phone, dest.path())
            });
            phone.put("/sdcard/DCIM/new.jpg", noise(7, PHOTO));
            meter.count(
                &format!("backup of {many}{how}, 1 new photo"),
                PHOTO,
                || back_up(&phone, dest.path()),
            );
            phone.put_at("/sdcard/DCIM/new.jpg", noise(8, PHOTO), 1_800_000_000);
            meter.count(
                &format!("backup of {many}{how}, 1 changed photo"),
                PHOTO,
                || {
                    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();
                    assert_eq!(s.copied, 1);
                },
            );
            let sums = fs::metadata(root.join("checksums.sha256")).unwrap().len();
            println!(
                "writes: backup of {many}{how}: its checksum file is {:.3} MB",
                sums as f64 / MB
            );
            forget(&root);
        }
    }

    /// A repeat backup of a phone with files, contacts, messages and an app, when nothing changed
    /// on it: what the checksum list costs when the sums of the personal data and of the app's
    /// list of pieces are taken out and put back.
    #[test]
    #[ignore = "timing run"]
    fn bytes_written_when_messages_and_apps_did_not_change() {
        const MANY: usize = 20_000;
        let meter = Meter::new();
        let phone = FakePhone::with_helper();
        for i in 0..MANY {
            phone.put(&format!("/sdcard/{}", at(i)), format!("photo {i}"));
        }
        phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
        phone.add_text("+919845012345", 1_700_000_000, 1, "See you soon");
        phone.add_app("com.example", &[("base.apk", "installer")]);
        let dest = meter.folder();
        let run = |apps: bool, data: bool| {
            let pick = Pick {
                apps,
                data,
                ..Pick::default()
            };
            let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();
            assert!(s.errors.is_empty(), "{:?}", s.errors);
            (s.root, s.copied)
        };
        let (root, _) = run(true, true);
        for (what, apps, data) in [
            ("files only", false, false),
            ("files and messages", false, true),
            ("files, messages and apps", true, true),
        ] {
            let name = format!("backup of {MANY}, nothing changed, {what}");
            let (_, copied) = meter.count(&name, 0, || run(apps, data));
            println!("writes: {what}: {copied} copied");
        }
        let sums = fs::metadata(root.join("checksums.sha256")).unwrap().len();
        println!("writes: its checksum file is {:.3} MB", sums as f64 / MB);
    }

    /// "Check file contents" in File transfer mode, when no file changed.
    #[test]
    #[ignore = "timing run"]
    fn bytes_written_when_contents_are_checked_in_file_transfer_mode() {
        let meter = Meter::new();
        for (set, many, len) in [
            ("1,000 files of 8 KB", 1_000, 8_000),
            ("20 photos of 3 MB", 20, 3_000_000),
            ("1 video of 300 MB", 1, 300_000_000),
        ] {
            let phone = FakeMtp::new(&["Internal shared storage"]);
            for i in 0..many {
                let path = phone.storage(0).join(at(i));
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, noise(i as u64, len)).unwrap();
            }
            let dest = meter.folder();
            let run = |check_contents: bool| {
                let pick = Pick {
                    check_contents,
                    ..files_only()
                };
                let s = mtp_backup(dest.path(), &pick, &quiet).unwrap();
                assert!(s.errors.is_empty(), "{:?}", s.errors);
                s.copied
            };
            assert_eq!(run(false), many);
            let name = format!("{set}, contents checked, nothing changed");
            assert_eq!(meter.count(&name, 0, || run(true)), 0);
        }
    }

    /// A few photos over USB debugging, with and without a password: small enough for a slow
    /// drive.
    #[test]
    #[ignore = "timing run"]
    fn bytes_written_for_a_few_photos_with_and_without_a_password() {
        let (many, len) = (20, 3_000_000);
        let meter = Meter::new();
        for (password, how) in [(false, "no password"), (true, "password")] {
            let phone = FakePhone::new();
            let dest = meter.folder();
            let root = protected(&phone, dest.path());
            if !password {
                unprotect(&root, &quiet).unwrap();
            }
            fill(&phone, many, len);
            meter.count(&format!("20 photos of 3 MB, {how}"), many * len, || {
                back_up(&phone, dest.path())
            });
            meter.count(&format!("20 photos of 3 MB, {how}, Verify"), 0, || {
                verify(&root, &quiet).unwrap()
            });
            forget(&root);
        }
    }
}
