//! Settings > Cloud: connecting the user's own Google Drive, OneDrive or Dropbox, sending
//! backups there after each backup or by hand, and getting them back.

use crate::*;
use phone_backup::cloud::{self, AppIds, CloudError, Kind, Parts, Remote, Vault};
use std::collections::BTreeMap;

/// One connected cloud account and what the user chose for it. The sign-in key itself is in
/// this computer's store of passwords (Credential Manager or the desktop's keyring), never here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Account {
    pub(crate) kind: Kind,
    /// The email the company gave for the account.
    pub(crate) email: String,
    /// Send every new backup here when it ends.
    pub(crate) auto: bool,
    /// Send only backups that have a password, so the company cannot open what is inside.
    pub(crate) lock: bool,
}

/// What the cloud part of Settings keeps between runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CloudPrefs {
    pub(crate) accounts: Vec<Account>,
    /// The last send of each backup to each account: (backup folder, cloud key, email) to
    /// (when, in seconds since 1970, and what it said).
    pub(crate) sent: BTreeMap<(String, String, String), (u64, String)>,
    /// Backup folders whose send was cut off by closing the app: sent again at the next start.
    pub(crate) pending: BTreeSet<String>,
    /// Keep the backup on this PC too. Off: straight to cloud (beta), photos and files leave
    /// this PC once every connected cloud holds them.
    pub(crate) keep_pc: bool,
}

impl Default for CloudPrefs {
    fn default() -> CloudPrefs {
        CloudPrefs {
            accounts: Vec::new(),
            sent: BTreeMap::new(),
            pending: BTreeSet::new(),
            keep_pc: true,
        }
    }
}

/// A field of a saved line: tabs and line breaks would split it, so they become spaces.
fn field(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

impl CloudPrefs {
    /// Reads what `to_kv` wrote; a line that does not read is dropped.
    pub(crate) fn from_kv(get: &dyn Fn(&str) -> Option<String>) -> CloudPrefs {
        let text = |key: &str| get(key).unwrap_or_default();
        let accounts = text("clouds")
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                let kind = Kind::from_key(f.next()?)?;
                let email = f.next().filter(|e| !e.is_empty())?.to_string();
                let auto = f.next() != Some("0");
                let lock = f.next() != Some("0");
                Some(Account {
                    kind,
                    email,
                    auto,
                    lock,
                })
            })
            .collect();
        let sent = text("cloud_sent")
            .lines()
            .filter_map(|line| {
                let mut f = line.splitn(5, '\t');
                let key = (
                    f.next()?.to_string(),
                    f.next()?.to_string(),
                    f.next()?.to_string(),
                );
                let at = f.next()?.parse().ok()?;
                Some((key, (at, f.next()?.to_string())))
            })
            .collect();
        let pending = text("cloud_pending")
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        CloudPrefs {
            accounts,
            sent,
            pending,
            // On unless the user turned it off.
            keep_pc: text("cloud_keep_pc") != "0",
        }
    }

    /// The settings as key-value pairs to store.
    pub(crate) fn to_kv(&self) -> Vec<(&'static str, String)> {
        let bit = |b: bool| if b { "1" } else { "0" };
        let accounts = self
            .accounts
            .iter()
            .map(|a| {
                format!(
                    "{}\t{}\t{}\t{}\n",
                    a.kind.key(),
                    field(&a.email),
                    bit(a.auto),
                    bit(a.lock)
                )
            })
            .collect();
        let sent = self
            .sent
            .iter()
            .map(|((root, kind, email), (at, line))| {
                format!(
                    "{}\t{}\t{}\t{at}\t{}\n",
                    field(root),
                    field(kind),
                    field(email),
                    field(line)
                )
            })
            .collect();
        let pending = self.pending.iter().map(|p| field(p) + "\n").collect();
        vec![
            ("clouds", accounts),
            ("cloud_sent", sent),
            ("cloud_pending", pending),
            ("cloud_keep_pc", bit(self.keep_pc).to_string()),
        ]
    }

    /// The account of `kind` with this email.
    fn find(&self, kind: Kind, email: &str) -> Option<usize> {
        self.accounts
            .iter()
            .position(|a| a.kind == kind && a.email == email)
    }
}

/// A backup found in a cloud account, for the "Backups in your cloud" dialog.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Listed {
    pub(crate) kind: Kind,
    pub(crate) email: String,
    pub(crate) folder: String,
}

/// One line of a send: the backup, the account it went to (None for straight to cloud's own
/// step), and what came of it.
type SendLine = (PathBuf, Option<Account>, Result<String, String>);

/// Everything the cloud part of the window holds while it runs.
pub(crate) struct CloudState {
    pub(crate) prefs: CloudPrefs,
    vault: Vault,
    ids: AppIds,
    /// What the running cloud job does, in words; None while none runs.
    pub(crate) busy: Option<String>,
    /// The running cloud job's progress line and how far it is.
    pub(crate) line: String,
    pub(crate) fraction: Option<f32>,
    /// The running cloud job's Stop button.
    cancel: job::Cancel,
    /// What the last cloud job said.
    pub(crate) msg: Option<Result<String, String>>,
    /// The "Before you connect" card of this cloud is open.
    pub(crate) before: Option<Kind>,
    /// The Sign out dialog of this account is open.
    pub(crate) sign_out: Option<usize>,
    /// The computer is on a connection paid by the amount sent: these backups wait for a yes.
    pub(crate) metered: Option<Vec<PathBuf>>,
    /// The "Backups in your cloud" dialog is open, with what the clouds hold (None while read).
    pub(crate) list: Option<Option<Result<Vec<Listed>, String>>>,
    /// The window was asked to close while a send runs.
    pub(crate) close_ask: bool,
    /// The user chose to close while a send runs.
    pub(crate) close_anyway: bool,
}

impl CloudState {
    pub(crate) fn new(prefs: CloudPrefs) -> CloudState {
        CloudState {
            prefs,
            vault: if cfg!(test) {
                Vault::in_memory()
            } else {
                Vault::on_this_computer()
            },
            ids: AppIds::built_in(),
            busy: None,
            line: String::new(),
            fraction: None,
            cancel: job::Cancel::new(),
            msg: None,
            before: None,
            sign_out: None,
            metered: None,
            list: None,
            close_ask: false,
            close_anyway: false,
        }
    }

    /// The account, opened with its saved sign-in.
    fn open(&self, a: &Account) -> Box<dyn Remote> {
        cloud::saved(a.kind, &self.ids, &self.vault, &a.email)
    }

    /// True when any open cloud dialog should take Esc first.
    pub(crate) fn dialog_open(&self) -> bool {
        self.before.is_some()
            || self.sign_out.is_some()
            || self.metered.is_some()
            || self.list.is_some()
            || self.close_ask
    }
}

/// The status line of one backup in one account, as the Restore page shows it.
pub(crate) fn sent_line(kind: Kind, when: Option<&(u64, String)>, now: u64) -> String {
    match when {
        None => format!("{}: not sent yet.", kind.name()),
        Some((at, line)) => {
            let days = now.saturating_sub(*at) / 86_400;
            format!("{line} (last sent {})", days_ago(Some(days)))
        }
    }
}

/// What unticking "Keep a copy on this PC" does.
pub(crate) const KEEP_PC_NOTE: &str = phone_backup::by_system!(
    "Straight to cloud (beta): after each backup, photos and files leave this PC once every connected cloud holds the same copy. The next backup copies only what is new. Restoring them needs a download from the cloud first.",
    "Straight to cloud (beta): after each backup, photos and files leave this computer once every connected cloud holds the same copy. The next backup copies only what is new. Restoring them needs a download from the cloud first."
);

/// A backup that keeps some files only in the cloud, on the Restore page.
pub(crate) const CLOUD_ONLY_NOTE: &str = "Some photos and files of this backup are kept only in the cloud. Download it from Backups in your cloud before restoring them.";

/// Seconds since 1970, now.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The limits the user reads before connecting a cloud (plan section 5).
pub(crate) fn before_lines(kind: Kind) -> Vec<String> {
    let (name, company, free) = (kind.name(), kind.company(), kind.free_gb());
    let mut lines = vec![
        "Speed: your internet upload speed decides. At 10 Mbps, about 4.5 GB an hour, so a 50 GB phone takes about 11 hours the first time. Later backups send only what changed.".to_string(),
        format!(
            "Space: {company} gives {free} GB free{}. If it fills, the send stops and nothing already there is harmed.",
            if kind == Kind::GoogleDrive {
                ", shared with Gmail and Google Photos"
            } else {
                ""
            }
        ),
        format!(
            phone_backup::by_system!("Your PC stays on. The phone's files travel phone to PC to {company}. The phone can be unplugged once its part is done, but the PC must stay on and online until the send finishes. The app keeps it awake while sending. Closing the app pauses; it carries on next time.", "Your computer stays on. The phone's files travel phone to computer to {company}. The phone can be unplugged once its part is done, but the computer must stay on and online until the send finishes. The app keeps it awake while sending. Closing the app pauses; it carries on next time."),
            company = company
        ),
        "Data plan: on a mobile hotspot or metered Wi-Fi the app asks first.".to_string(),
        format!(
            "Privacy: without Lock, {company} can read every file. With Lock, {company} still sees file names, sizes and dates."
        ),
        format!(
            phone_backup::by_system!("{company}'s rules apply: your account, its space and its terms are {company}'s. Keep the copy on this PC too unless you are sure.", "{company}'s rules apply: your account, its space and its terms are {company}'s. Keep the copy on this computer too unless you are sure."),
            company = company
        ),
        phone_backup::by_system!("Getting it back means downloading it to a PC first, so you need free space there.", "Getting it back means downloading it to a computer first, so you need free space there.")
            .to_string(),
    ];
    match kind {
        Kind::GoogleDrive => {
            lines.push("Up to 750 GB can be sent to Google Drive per day.".to_string())
        }
        Kind::OneDrive => lines.push(
            "A work or school account may need your IT team to approve Phone Backup.".to_string(),
        ),
        Kind::Dropbox => {}
    }
    lines.push(format!(
        "Backups go to {}, and the app can see only that folder of your {name}.",
        kind.folder()
    ));
    lines
}

/// What Lock means, shown when it is turned off.
pub(crate) fn no_lock_warning(kind: Kind) -> String {
    format!(
        "Without Lock, {} can open every photo, message and contact in this backup. Lock hides what is inside each file; file names, sizes and dates stay visible.",
        kind.company()
    )
}

/// Why a backup is not sent to an account that sends locked backups only, or None to send it.
pub(crate) fn lock_refusal(a: &Account, has_password: bool) -> Option<String> {
    (a.lock && !has_password).then(|| {
        format!(
            "Not sent to {}: Lock is on and this backup has no password. Give it one on the Restore page (Password…), or turn Lock off in Settings > Cloud.",
            a.kind.name()
        )
    })
}

/// A library message as the cloud's progress line: the words, and how far, when it says.
fn progress_of(m: Msg) -> Option<(String, Option<f32>)> {
    match m {
        Msg::Status(s) => Some((s, None)),
        Msg::Step { done, total, line } => Some((
            line,
            (total > 0).then(|| (done as f32 / total as f32).min(1.0)),
        )),
        _ => None,
    }
}

impl App {
    /// Runs a cloud job on a worker, keeping the computer awake, with its own Stop button and
    /// progress line, then hands its result to `then` on the window's thread.
    fn cloud_job<T: Send + 'static>(
        &mut self,
        what: String,
        work: impl FnOnce(&dyn Fn(Msg)) -> T + Send + 'static,
        then: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        self.cloud.busy = Some(what.clone());
        self.cloud.line = what;
        self.cloud.fraction = None;
        self.cloud.msg = None;
        self.cloud.cancel = job::Cancel::new();
        let cancel = self.cloud.cancel.clone();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let _job = cancel.enter();
            job::keep_awake(true);
            let last = std::sync::Mutex::new(None::<Instant>);
            let report = |m: Msg| {
                let Some((line, fraction)) = progress_of(m) else {
                    return;
                };
                // Ten lines a second at most: a fast send says more than the window can show.
                let mut at = last.lock().unwrap_or_else(|e| e.into_inner());
                if at.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
                    return;
                }
                *at = Some(Instant::now());
                let _ = tx.send(Event::Then(Box::new(move |app: &mut App| {
                    if app.cloud.busy.is_some() {
                        app.cloud.line = line;
                        app.cloud.fraction = fraction;
                    }
                })));
                ctx.request_repaint();
            };
            let r = jobs::caught(|| work(&report));
            job::keep_awake(false);
            let _ = tx.send(Event::Then(Box::new(move |app: &mut App| {
                app.cloud.busy = None;
                app.cloud.fraction = None;
                then(app, r);
            })));
            ctx.request_repaint();
        });
    }

    /// Opens the browser to sign in to `kind`, then lists the account.
    fn cloud_connect(&mut self, kind: Kind) {
        let (ids, vault) = (self.cloud.ids.clone(), self.cloud.vault.clone());
        self.cloud_job(
            format!(
                "Waiting for the {} sign-in in your browser…",
                kind.company()
            ),
            move |_| {
                let cloud =
                    cloud::connect(kind, &ids, &vault, &cloud::open_browser, &job::stopped)?;
                Ok::<_, CloudError>(cloud.account().to_string())
            },
            move |app, r| match r.and_then(|r| r.map_err(|e| e.to_string())) {
                Ok(email) => {
                    let p = &mut app.cloud.prefs;
                    if p.find(kind, &email).is_none() {
                        p.accounts.push(Account {
                            kind,
                            email: email.clone(),
                            auto: true,
                            lock: true,
                        });
                    }
                    app.cloud.msg = Some(Ok(format!(
                        "Connected as {email}. Backups go to {}.",
                        kind.folder()
                    )));
                }
                Err(e) => app.cloud.msg = Some(Err(e)),
            },
        );
    }

    /// Takes the account away from this computer: asks the company to cancel the sign-in and
    /// deletes the key here. Files already in the cloud stay.
    fn cloud_sign_out(&mut self, i: usize) {
        let Some(a) = self.cloud.prefs.accounts.get(i).cloned() else {
            return;
        };
        let cloud = self.cloud.open(&a);
        self.cloud_job(
            format!("Signing out of {}…", a.kind.name()),
            move |_| cloud.sign_out(),
            move |app, r| {
                let p = &mut app.cloud.prefs;
                if let Some(i) = p.find(a.kind, &a.email) {
                    p.accounts.remove(i);
                }
                app.cloud.msg = Some(match r.and_then(|r| r.map_err(|e| e.to_string())) {
                    Ok(()) => Ok(format!(
                        "Signed out of {} ({}). The backups already there stay.",
                        a.kind.name(),
                        a.email
                    )),
                    Err(e) => Err(format!(
                        phone_backup::by_system!("Signed out on this PC, but {} did not answer: {e} You can remove Phone Backup on {}.", "Signed out on this computer, but {} did not answer: {e} You can remove Phone Backup on {}."),
                        a.kind.company(),
                        cloud::access_page(a.kind),
                        e = e
                    )),
                });
            },
        );
    }

    /// After a backup: sends each backup it saved to every account set to send automatically.
    pub(crate) fn cloud_after_backup(&mut self, done: &[Summary]) {
        let roots: Vec<PathBuf> = done.iter().map(|s| s.root.clone()).collect();
        if roots.is_empty() || !self.cloud.prefs.accounts.iter().any(|a| a.auto) {
            return;
        }
        self.cloud_send(roots, true, false);
    }

    /// Sends the backups at `roots` to the accounts set to send automatically (`auto`) or to all
    /// of them. On a metered connection asks first unless `metered_ok`.
    pub(crate) fn cloud_send(&mut self, roots: Vec<PathBuf>, auto: bool, metered_ok: bool) {
        if self.cloud.busy.is_some() {
            self.cloud.msg = Some(Err(
                "A cloud job is running. Send again when it ends.".to_string()
            ));
            return;
        }
        let accounts: Vec<Account> = self
            .cloud
            .prefs
            .accounts
            .iter()
            .filter(|a| !auto || a.auto)
            .cloned()
            .collect();
        if accounts.is_empty() {
            self.cloud.msg = Some(Err(
                "No cloud is connected. Connect one in Settings > Cloud.".to_string(),
            ));
            return;
        }
        if !metered_ok && cloud::metered() {
            self.cloud.metered = Some(roots);
            return;
        }
        for r in &roots {
            if let Some(r) = r.to_str() {
                self.cloud.prefs.pending.insert(r.to_string());
            }
        }
        let opened: Vec<(Account, Box<dyn Remote>)> = accounts
            .into_iter()
            .map(|a| {
                let c = self.cloud.open(&a);
                (a, c)
            })
            .collect();
        let vault = self.cloud.vault.clone();
        // Straight to cloud only when this send reaches every connected cloud: a file must not
        // leave this PC while a cloud that should have it does not.
        let release = !self.cloud.prefs.keep_pc && opened.len() == self.cloud.prefs.accounts.len();
        let names: Vec<&str> = opened.iter().map(|(a, _)| a.kind.name()).collect();
        let what = format!(
            "{}Sending to {}…",
            if auto {
                "The phone can be unplugged. "
            } else {
                ""
            },
            names.join(" and ")
        );
        self.cloud_job(
            what,
            move |report| {
                let mut out = Vec::new();
                for root in &roots {
                    let mut all_sent = true;
                    for (a, cloud) in &opened {
                        if job::stopped() {
                            return out;
                        }
                        let line = match lock_refusal(a, password::has_password(root)) {
                            Some(no) => Err(no),
                            None => cloud::send_backup(cloud.as_ref(), root, &vault, report)
                                .map(|s| s.line(a.kind.name()))
                                .map_err(|e| e.to_string()),
                        };
                        all_sent &= line.is_ok();
                        out.push((root.clone(), Some(a.clone()), line));
                    }
                    if release && all_sent && !job::stopped() {
                        report(Msg::Status(
                            phone_backup::by_system!(
                                "Checking each file in the cloud before it leaves this PC…",
                                "Checking each file in the cloud before it leaves this computer…"
                            )
                            .into(),
                        ));
                        let clouds: Vec<&dyn Remote> =
                            opened.iter().map(|(_, c)| c.as_ref()).collect();
                        let freed = cloud::release_sent(root, &clouds)
                            .map(|r| r.line())
                            .map_err(|e| e.to_string());
                        let said = freed.map(|l| format!("Straight to cloud (beta): {l}"));
                        out.push((root.clone(), None, said));
                    }
                }
                out
            },
            move |app, r| app.cloud_sent(r),
        );
    }

    /// A send ended: keeps each backup's line for the Restore page and says how it went.
    fn cloud_sent(&mut self, r: Result<Vec<SendLine>, String>) {
        let results = match r {
            Ok(r) => r,
            Err(e) => {
                self.cloud.msg = Some(Err(e));
                return;
            }
        };
        let stopped = self.cloud.cancel.stopped();
        let now = now_secs();
        let mut lines = Vec::new();
        let mut failed = false;
        for (root, a, line) in results {
            match line {
                Ok(l) => {
                    if let Some(a) = a {
                        let key = (
                            root.to_string_lossy().into_owned(),
                            a.kind.key().to_string(),
                            a.email.clone(),
                        );
                        self.cloud.prefs.sent.insert(key, (now, l.clone()));
                    }
                    if let Some(r) = root.to_str() {
                        self.cloud.prefs.pending.remove(r);
                    }
                    lines.push(l);
                }
                Err(e) => {
                    failed = true;
                    lines.push(e);
                }
            }
        }
        if stopped && !self.cloud.close_anyway {
            // Stopped by hand: nothing is sent again by itself at the next start.
            self.cloud.prefs.pending.clear();
            lines.push("Stopped. The next send carries on where this one ended.".to_string());
            failed = true;
        }
        let text = lines.join(" ");
        self.cloud.msg = Some(if failed { Err(text) } else { Ok(text) });
    }

    /// Reads which backups each connected account holds.
    fn cloud_list(&mut self) {
        self.cloud.list = Some(None);
        let opened: Vec<(Account, Box<dyn Remote>)> = self
            .cloud
            .prefs
            .accounts
            .iter()
            .map(|a| (a.clone(), self.cloud.open(a)))
            .collect();
        self.later(
            move || {
                let mut found = Vec::new();
                for (a, cloud) in opened {
                    let folders = cloud.folders().map_err(|e| e.to_string())?;
                    found.extend(folders.into_iter().map(|folder| Listed {
                        kind: a.kind,
                        email: a.email.clone(),
                        folder,
                    }));
                }
                Ok(found)
            },
            |app, r| {
                if app.cloud.list.is_some() {
                    app.cloud.list = Some(Some(r.and_then(|r| r)));
                }
            },
        );
    }

    /// Downloads a backup from the cloud into the backup folder, then lists the folder again.
    fn cloud_download(&mut self, l: Listed) {
        let Some(a) = self
            .cloud
            .prefs
            .accounts
            .iter()
            .find(|a| a.kind == l.kind && a.email == l.email)
            .cloned()
        else {
            return;
        };
        let cloud = self.cloud.open(&a);
        let dest = self.dest.clone();
        self.cloud_job(
            format!("Downloading {} from {}…", l.folder, a.kind.name()),
            move |report| {
                let into = cloud::download_place(&dest, &l.folder, cloud.as_ref());
                cloud::download_backup(cloud.as_ref(), &l.folder, &into, &Parts::default(), report)
                    .map(|line| (into, line))
                    .map_err(|e| e.to_string())
            },
            |app, r| {
                app.cloud.msg = Some(match r.and_then(|r| r) {
                    Ok((into, line)) => {
                        app.scan(&app.dest.clone());
                        Ok(format!("Downloaded to {}. {line}", into.display()))
                    }
                    Err(e) => Err(e),
                });
            },
        );
    }

    /// Checks a cloud copy against what was sent: by the company's fingerprints, or with
    /// `whole` by downloading every file without keeping it.
    fn cloud_check(&mut self, l: Listed, whole: bool) {
        let Some(a) = self
            .cloud
            .prefs
            .accounts
            .iter()
            .find(|a| a.kind == l.kind && a.email == l.email)
            .cloned()
        else {
            return;
        };
        let cloud = self.cloud.open(&a);
        let root = self.dest.join(&l.folder);
        self.cloud_job(
            format!("Checking {} in {}…", l.folder, a.kind.name()),
            move |report| {
                cloud::check_cloud(cloud.as_ref(), &l.folder, &root, whole, report)
                    .map(|c| c.line(a.kind.name()))
                    .map_err(|e| e.to_string())
            },
            |app, r| app.cloud.msg = Some(r.and_then(|r| r)),
        );
    }

    /// Sends again the backups whose send was cut off when the app closed.
    pub(crate) fn cloud_resume(&mut self) {
        let roots: Vec<PathBuf> = self
            .cloud
            .prefs
            .pending
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .collect();
        if roots.is_empty() {
            self.cloud.prefs.pending.clear();
        } else {
            self.cloud_send(roots, true, false);
        }
    }

    /// Stops the running cloud job.
    pub(crate) fn cloud_stop(&mut self) {
        self.cloud.cancel.stop();
    }

    /// Settings > Cloud: the accounts, their choices and the buttons that connect more.
    pub(crate) fn cloud_plate(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(txt("Cloud", 13.0, 600.0, t.ink));
            ui.add(
                egui::Label::new(txt(
                    phone_backup::by_system!("Send backups to your own Google Drive, OneDrive or Dropbox. The app talks to the company straight from this PC, sees only its own folder there, and keeps no account of its own.", "Send backups to your own Google Drive, OneDrive or Dropbox. The app talks to the company straight from this computer, sees only its own folder there, and keeps no account of its own."),
                    12.0,
                    400.0,
                    t.muted,
                ))
                .wrap(),
            );
            ui.add_space(8.0);
            let busy = self.cloud.busy.is_some();
            let mut remove = None;
            for (i, a) in self.cloud.prefs.accounts.iter_mut().enumerate() {
                ui.add(
                    egui::Label::new(txt(
                        &format!(
                            "{}: connected as {}. Backups go to {}.",
                            a.kind.name(),
                            a.email,
                            a.kind.folder()
                        ),
                        13.0,
                        400.0,
                        t.ink,
                    ))
                    .wrap(),
                );
                ui.checkbox(&mut a.auto, "Send every new backup here automatically");
                ui.checkbox(&mut a.lock, "Lock backups sent to the cloud");
                if !a.lock {
                    ui.add(
                        egui::Label::new(txt(&no_lock_warning(a.kind), 12.0, 400.0, t.warning))
                            .wrap(),
                    );
                }
                if quiet(ui, t, "Sign out…", !busy).clicked() {
                    remove = Some(i);
                }
                ui.add_space(8.0);
            }
            if remove.is_some() {
                self.cloud.sign_out = remove;
            }
            ui.horizontal_wrapped(|ui| {
                for kind in Kind::ALL {
                    let words = format!("{} ({} GB free)", kind.name(), kind.free_gb());
                    if quiet(ui, t, &words, !busy)
                        .on_hover_text(format!("Connect your {} account.", kind.name()))
                        .on_disabled_hover_text("Wait for the cloud job to finish.")
                        .clicked()
                    {
                        self.cloud.before = Some(kind);
                    }
                }
            });
            self.cloud_progress(ui, t);
        });
        ui.add_space(6.0);
    }

    /// The running cloud job's line, bar and Stop, or what the last one said.
    pub(crate) fn cloud_progress(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        if self.cloud.busy.is_some() {
            ui.add_space(6.0);
            ui.add(egui::Label::new(txt(&self.cloud.line, 12.0, 400.0, t.ink)).wrap());
            if let Some(f) = self.cloud.fraction {
                ui.add(egui::ProgressBar::new(f).desired_height(6.0));
            }
            if quiet(ui, t, "Stop", !self.cloud.cancel.stopped()).clicked() {
                self.cloud_stop();
            }
        } else if let Some(msg) = &self.cloud.msg {
            ui.add_space(6.0);
            let (words, c) = match msg {
                Ok(m) => (m.as_str(), t.ink),
                Err(e) => (e.as_str(), t.error),
            };
            ui.add(egui::Label::new(txt(words, 12.0, 400.0, c)).wrap());
        }
    }

    /// True when the Backup page shows where new backups are also sent.
    pub(crate) fn cloud_row_shown(&self) -> bool {
        self.cloud.prefs.accounts.iter().any(|a| a.auto)
    }

    /// The Backup page's line: which clouds a new backup also goes to, and whether this PC
    /// keeps a copy too. Changed only while nothing runs (`can`).
    pub(crate) fn cloud_backup_row(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let names: Vec<&str> = self
            .cloud
            .prefs
            .accounts
            .iter()
            .filter(|a| a.auto)
            .map(|a| a.kind.name())
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.label(txt(
                &format!("Also sends to {}.", names.join(" and ")),
                12.0,
                400.0,
                t.muted,
            ));
            ui.add_enabled(
                can,
                egui::Checkbox::new(
                    &mut self.cloud.prefs.keep_pc,
                    phone_backup::by_system!(
                        "Keep a copy on this PC",
                        "Keep a copy on this computer"
                    ),
                ),
            )
            .on_hover_text(KEEP_PC_NOTE);
        });
        if !self.cloud.prefs.keep_pc {
            ui.add(egui::Label::new(txt(KEEP_PC_NOTE, 12.0, 400.0, t.warning)).wrap());
        }
    }

    /// The Restore page's cloud line for the chosen backup, with Send to cloud.
    pub(crate) fn cloud_backup_rows(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        root: &Path,
        locked: bool,
    ) {
        if phone_backup::library::Held::read(root).any_latest() {
            ui.add(egui::Label::new(txt(CLOUD_ONLY_NOTE, 12.0, 400.0, t.warning)).wrap());
        }
        let now = now_secs();
        let key_root = root.to_string_lossy().into_owned();
        for a in &self.cloud.prefs.accounts {
            let key = (key_root.clone(), a.kind.key().to_string(), a.email.clone());
            let line = sent_line(a.kind, self.cloud.prefs.sent.get(&key), now);
            ui.add(egui::Label::new(txt(&line, 12.0, 400.0, t.muted)).wrap());
        }
        let connected = !self.cloud.prefs.accounts.is_empty();
        let can = connected && !locked && self.cloud.busy.is_none();
        let why = if !connected {
            "Connect a cloud in Settings > Cloud first."
        } else {
            "Wait for the job to finish."
        };
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, "Send to cloud", can)
                .on_hover_text("Sends what is new or changed since the last send.")
                .on_disabled_hover_text(why)
                .clicked()
            {
                self.cloud_send(vec![root.to_path_buf()], false, false);
            }
            if quiet(ui, t, "Backups in your cloud…", connected && !locked)
                .on_disabled_hover_text(why)
                .clicked()
            {
                self.cloud_list();
            }
        });
        self.cloud_progress(ui, t);
    }

    /// The cloud's dialogs: Before you connect, Sign out, metered connection, the list of
    /// backups in the cloud and closing during a send.
    pub(crate) fn cloud_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(kind) = self.cloud.before {
            let lines = before_lines(kind);
            let answer = confirm(
                ctx,
                &format!("Before you connect {}", kind.name()),
                "I understand, connect",
                "Cancel",
                true,
                |ui| {
                    for l in &lines {
                        ui.add(egui::Label::new(format!("• {l}")).wrap());
                        ui.add_space(4.0);
                    }
                },
            );
            match answer {
                Some(true) => {
                    self.cloud.before = None;
                    self.cloud_connect(kind);
                }
                Some(false) => self.cloud.before = None,
                None => {}
            }
        }
        if let Some(i) = self.cloud.sign_out {
            let Some(a) = self.cloud.prefs.accounts.get(i).cloned() else {
                self.cloud.sign_out = None;
                return;
            };
            let answer = confirm(
                ctx,
                &format!("Sign out of {}?", a.kind.name()),
                "Sign out",
                "Cancel",
                true,
                |ui| {
                    ui.add(
                        egui::Label::new(format!(
                            phone_backup::by_system!("The sign-in for {} is removed from this PC and {} is asked to cancel it. The backups already in {} stay there; delete them in {} if you want them gone.", "The sign-in for {} is removed from this computer and {} is asked to cancel it. The backups already in {} stay there; delete them in {} if you want them gone."),
                            a.email,
                            a.kind.company(),
                            a.kind.folder(),
                            a.kind.name()
                        ))
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    let page = cloud::access_page(a.kind);
                    if ui
                        .link(format!(
                            "Remove Phone Backup from your {} account",
                            a.kind.company()
                        ))
                        .clicked()
                    {
                        let _ = cloud::open_browser(page);
                    }
                },
            );
            match answer {
                Some(true) => {
                    self.cloud.sign_out = None;
                    self.cloud_sign_out(i);
                }
                Some(false) => self.cloud.sign_out = None,
                None => {}
            }
        }
        if let Some(roots) = self.cloud.metered.clone() {
            let answer = confirm(
                ctx,
                "Send over a metered connection?",
                "Send now",
                "Not now",
                true,
                |ui| {
                    ui.add(
                        egui::Label::new(
                            phone_backup::by_system!("This PC is on a connection paid by the amount sent, such as a phone's hotspot. Sending a backup can use a lot of it. Not now: send it later from the Restore page.", "This computer is on a connection paid by the amount sent, such as a phone's hotspot. Sending a backup can use a lot of it. Not now: send it later from the Restore page."),
                        )
                        .wrap(),
                    );
                },
            );
            match answer {
                Some(true) => {
                    self.cloud.metered = None;
                    self.cloud_send(roots, true, true);
                }
                Some(false) => {
                    self.cloud.metered = None;
                    self.cloud.msg = Some(Err(
                        "Not sent: the connection is metered. Send it from the Restore page when you are ready.".to_string(),
                    ));
                }
                None => {}
            }
        }
        if self.cloud.list.is_some() {
            self.cloud_list_dialog(ctx);
        }
        if self.cloud.close_ask {
            let line = self.cloud.busy.clone().unwrap_or_default();
            let answer = confirm(
                ctx,
                "Close while sending to the cloud?",
                "Close and carry on later",
                "Keep sending",
                true,
                |ui| {
                    ui.add(
                        egui::Label::new(format!(
                            "{line} The send stops now and carries on where it ended the next time Phone Backup opens."
                        ))
                        .wrap(),
                    );
                },
            );
            match answer {
                Some(true) => {
                    self.cloud.close_ask = false;
                    self.cloud.close_anyway = true;
                    self.cloud_stop();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(false) => self.cloud.close_ask = false,
                None => {}
            }
        }
    }

    /// Lists the backups each connected cloud holds, each with Download and Check.
    fn cloud_list_dialog(&mut self, ctx: &egui::Context) {
        let t = tokens(ctx.global_style().visuals.dark_mode);
        let busy = self.cloud.busy.is_some() || self.running();
        let list = self.cloud.list.clone().flatten();
        let mut act = None;
        let close = dialog(
            ctx,
            "cloud_list",
            "Backups in your cloud",
            520.0,
            "Close",
            |ui| {
                match &list {
                    None => {
                        ui.label("Reading what your clouds hold…");
                    }
                    Some(Err(e)) => {
                        ui.add(egui::Label::new(txt(e, 13.0, 400.0, t.error)).wrap());
                    }
                    Some(Ok(found)) if found.is_empty() => {
                        ui.label("No backups were sent to your clouds yet.");
                    }
                    Some(Ok(found)) => {
                        for l in found {
                            ui.add(
                                egui::Label::new(txt(
                                    &format!("{}  ({}, {})", l.folder, l.kind.name(), l.email),
                                    13.0,
                                    600.0,
                                    t.ink,
                                ))
                                .wrap(),
                            );
                            ui.horizontal_wrapped(|ui| {
                            if quiet(ui, &t, phone_backup::by_system!("Download to this PC", "Download to this computer"), !busy)
                                .on_hover_text("Brings the backup back as a normal backup folder, each file checked.")
                                .clicked()
                            {
                                act = Some((l.clone(), 0));
                            }
                            let here = self.dest.join(&l.folder).is_dir();
                            if quiet(ui, &t, "Check in cloud", !busy && here)
                                .on_hover_text("Compares each file's fingerprint in the cloud with the one saved when it was sent. Downloads nothing.")
                                .on_disabled_hover_text(phone_backup::by_system!("Needs the same backup on this PC, for its password.", "Needs the same backup on this computer, for its password."))
                                .clicked()
                            {
                                act = Some((l.clone(), 1));
                            }
                            if quiet(ui, &t, "Check by downloading", !busy && here)
                                .on_hover_text("Downloads every file and checks it here, without keeping it.")
                                .on_disabled_hover_text(phone_backup::by_system!("Needs the same backup on this PC, for its password.", "Needs the same backup on this computer, for its password."))
                                .clicked()
                            {
                                act = Some((l.clone(), 2));
                            }
                        });
                            ui.add_space(6.0);
                        }
                    }
                }
                ui.add_space(4.0);
                ui.add(
                egui::Label::new(txt(
                    "Older versions removed by the cleanup rule go to the company's bin, so their space comes back only when the bin empties, after about 30 days.",
                    12.0,
                    400.0,
                    t.muted,
                ))
                .wrap(),
            );
                self.cloud_progress(ui, &t);
            },
        );
        if let Some((l, what)) = act {
            match what {
                0 => self.cloud_download(l),
                n => self.cloud_check(l, n == 2),
            }
        }
        if close {
            self.cloud.list = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(kv: &[(&'static str, String)]) -> CloudPrefs {
        let map: HashMap<&str, String> = kv.iter().cloned().collect();
        CloudPrefs::from_kv(&|k| map.get(k).cloned())
    }

    fn account(kind: Kind, auto: bool, lock: bool) -> Account {
        Account {
            kind,
            email: "anna@example.com".into(),
            auto,
            lock,
        }
    }

    #[test]
    fn connected_accounts_and_sends_survive_a_save_and_load() {
        let mut saved = CloudPrefs {
            accounts: vec![
                account(Kind::GoogleDrive, true, true),
                account(Kind::Dropbox, false, false),
            ],
            keep_pc: false,
            ..CloudPrefs::default()
        };
        saved.sent.insert(
            (
                r"C:\Phone backups\Pixel 7".into(),
                "gdrive".into(),
                "anna@example.com".into(),
            ),
            (
                1_766_000_000,
                "Sent 3 files (1.2 MB) to Google Drive.".into(),
            ),
        );
        saved.pending.insert(r"C:\Phone backups\Pixel 7".into());
        assert_eq!(read(&saved.to_kv()), saved);
    }

    #[test]
    fn a_tab_or_line_break_in_a_saved_line_cannot_split_it() {
        let mut saved = CloudPrefs::default();
        saved.sent.insert(
            ("a\tb".into(), "gdrive".into(), "x@y".into()),
            (5, "one\ntwo".into()),
        );
        let back = read(&saved.to_kv());
        let ((root, _, _), (at, line)) = back.sent.into_iter().next().unwrap();
        assert_eq!((root.as_str(), at, line.as_str()), ("a b", 5, "one two"));
    }

    #[test]
    fn a_first_run_keeps_a_copy_on_this_pc() {
        assert!(read(&[]).keep_pc);
        assert!(CloudPrefs::default().keep_pc);
    }

    #[test]
    fn a_saved_line_for_an_unknown_cloud_is_dropped() {
        let p = read(&[(
            "clouds",
            "icloud\tanna@example.com\t1\t1\ngdrive\t\t1\t1\nonedrive\tbo@example.com\t0\t1\n"
                .into(),
        )]);
        assert_eq!(p.accounts.len(), 1);
        assert_eq!(p.accounts[0].kind, Kind::OneDrive);
        assert!(!p.accounts[0].auto);
    }

    #[test]
    fn lock_keeps_a_backup_without_a_password_off_the_cloud() {
        let locked = account(Kind::GoogleDrive, true, true);
        assert!(lock_refusal(&locked, false).is_some());
        assert!(lock_refusal(&locked, true).is_none());
        assert!(lock_refusal(&account(Kind::GoogleDrive, true, false), false).is_none());
    }

    #[test]
    fn each_before_you_connect_card_names_its_own_company_and_free_space() {
        for kind in Kind::ALL {
            let all = before_lines(kind).join(" ");
            assert!(all.contains(kind.company()), "{kind:?}");
            assert!(
                all.contains(&format!("{} GB free", kind.free_gb())),
                "{kind:?}"
            );
            assert!(all.contains(kind.folder()), "{kind:?}");
        }
        assert!(
            before_lines(Kind::OneDrive)
                .join(" ")
                .contains("work or school")
        );
        assert!(before_lines(Kind::GoogleDrive).join(" ").contains("750 GB"));
    }

    #[test]
    fn a_backup_never_sent_says_so_and_a_sent_one_says_when() {
        assert_eq!(sent_line(Kind::Dropbox, None, 0), "Dropbox: not sent yet.");
        let line = sent_line(
            Kind::Dropbox,
            Some(&(0, "Dropbox was already up to date.".into())),
            2 * 86_400,
        );
        assert_eq!(
            line,
            "Dropbox was already up to date. (last sent 2 days ago)"
        );
    }

    #[test]
    fn only_status_and_step_lines_move_the_cloud_progress() {
        assert_eq!(
            progress_of(Msg::Step {
                done: 1,
                total: 4,
                line: "Sending".into()
            }),
            Some(("Sending".into(), Some(0.25)))
        );
        assert_eq!(
            progress_of(Msg::Status("Reading".into())),
            Some(("Reading".into(), None))
        );
        assert!(
            progress_of(Msg::Progress {
                done: 1,
                total: 2,
                now: "a".into()
            })
            .is_none()
        );
    }
}
