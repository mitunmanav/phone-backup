//! Connecting a phone over Wi-Fi, by pairing code or QR code.

use crate::job::{Clock, Waited, poll_until};
use crate::phone::adb::{NO_ADB, QUICK, adb, adb_installed, logged_for};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Runs `adb pair` or `adb connect` and returns what adb said. A phone that stops answering
/// mid-pairing gives up after half a minute, so the window is never stuck waiting.
pub fn wifi(args: &[&str]) -> Result<String, String> {
    // Checked before adb runs, so the answer is the same whether adb is there or not.
    let Some(op) = args.first() else {
        return Err("Say whether to pair or to connect.".into());
    };
    match logged_for(adb().args(args), Duration::from_secs(30)) {
        Ok(o) => wifi_result(
            op,
            &format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Err(
            "The phone did not answer in time. Check that both are on the same Wi-Fi, then try again."
                .into(),
        ),
        Err(e) => Err(start_error(adb_installed(), &e)),
    }
}

/// Why adb could not be run: missing, or there and refused to start (such as blocked by
/// antivirus), with Windows' words.
fn start_error(installed: bool, e: &std::io::Error) -> String {
    if installed {
        format!(
            "adb on this computer could not be started ({e}). Restart the computer, or check that antivirus does not block adb, then try again."
        )
    } else {
        NO_ADB.into()
    }
}

/// The QR code being waited for; bump it to stop that wait.
pub static QR_WAIT: AtomicUsize = AtomicUsize::new(0);

/// A fresh service name and password, and the QR text Android's "Pair device with QR code"
/// reads: `WIFI:T:ADB;S:<name>;P:<password>;;`.
pub fn qr_code() -> (String, String, String) {
    let (name, password) = (format!("phone-backup-{}", word(6)), word(10));
    let text = format!("WIFI:T:ADB;S:{name};P:{password};;");
    (name, password, text)
}

/// `n` random letters and digits from the system's random source. Only these, so nothing needs
/// escaping in the QR text; no 0/O or 1/l, which look alike.
fn word(n: usize) -> String {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = vec![0u8; n];
    if getrandom::fill(&mut bytes).is_err() {
        // shortcut: no system random source is a broken computer; the time keeps the code working.
        use std::hash::BuildHasher;
        let mut r =
            std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now());
        for b in &mut bytes {
            *b = r as u8;
            r = r.rotate_right(5);
        }
    }
    // 32 letters divide 256, so each is equally likely.
    bytes
        .iter()
        .map(|b| LETTERS[usize::from(b % 32)] as char)
        .collect()
}

/// Waits for the phone that scanned the QR code to show up on the network, pairs with it and
/// connects. None when the wait was stopped. `id` is the QR_WAIT value of this code.
pub fn qr_pair(name: &str, password: &str, id: usize) -> Option<Result<String, String>> {
    if !adb_installed() {
        return Some(Err(NO_ADB.into()));
    }
    // adb started with mDNS off answers "ERROR: mdns daemon unavailable"; it would never see the phone.
    let check = logged_for(adb().args(["mdns", "check"]), QUICK);
    if check.is_ok_and(|o| mdns_off(&o)) {
        return Some(Err("adb on this computer cannot look for phones on the Wi-Fi. Pair with a code below instead.".into()));
    }
    // Only the wait for the scan can be stopped; once paired, the connect is seen through.
    let find = |service: &str, secs: u64, stoppable: bool, want: &dyn Fn(&str, &str) -> bool| {
        let waited = poll_until(
            Clock::Real,
            Duration::from_secs(secs),
            Duration::from_secs(1),
            || stoppable && QR_WAIT.load(Ordering::Relaxed) != id,
            || {
                // One adb call that fails or hangs is tried again on the next round, not taken
                // as "no phone".
                let out = logged_for(adb().args(["mdns", "services"]), QUICK).ok()?;
                find_service(&String::from_utf8_lossy(&out.stdout), service, want)
            },
        );
        match waited {
            Waited::Done(addr) => Some(addr),
            Waited::Cancelled | Waited::TimedOut => None,
        }
    };
    let Some(pair) = find("_adb-tls-pairing", 120, true, &|n, _| n == name) else {
        return (QR_WAIT.load(Ordering::Relaxed) == id).then(|| Err("No phone scanned the code in 2 minutes. Check that both are on the same Wi-Fi, then show a new code or pair with a code below.".into()));
    };
    if wifi(&["pair", &pair, password]).is_err() {
        return Some(Err(
            "The phone scanned the code but did not pair. Show a new code and scan it again."
                .into(),
        ));
    }
    // A paired phone announces its connect address on the same IP; adb may also connect by itself.
    let ip = format!("{}:", pair.rsplit_once(':').map_or("", |(ip, _)| ip));
    let connect = find("_adb-tls-connect", 20, false, &|_, a| a.starts_with(&ip));
    Some(match connect {
        Some(addr) => wifi(&["connect", &addr]),
        None => Ok("Paired. Now connect with step 2.".into()),
    })
}

/// True when `adb mdns check` said it cannot look for phones; some adb versions say it on the
/// error output.
fn mdns_off(check: &std::process::Output) -> bool {
    [&check.stdout, &check.stderr]
        .iter()
        .any(|o| String::from_utf8_lossy(o).contains("unavailable"))
}

/// The address of the first `adb mdns services` line for `service` whose name and address pass `want`.
/// Lines hold a name, a service type and an address, like
/// `phone-backup-abc _adb-tls-pairing._tcp 192.168.1.5:37145`, split by tabs.
fn find_service(list: &str, service: &str, want: &dyn Fn(&str, &str) -> bool) -> Option<String> {
    list.lines().find_map(|line| {
        // A name may hold spaces; only tabs split the parts.
        let mut w = line.split('\t').map(str::trim);
        let (name, kind, addr) = (w.next()?, w.next()?, w.next()?);
        (kind.starts_with(service) && want(name, addr)).then(|| addr.to_string())
    })
}

/// Turns what `adb pair` or `adb connect` printed into plain words. `adb connect` exits 0
/// even when it could not connect, so the words are all there is to go on.
pub fn wifi_result(cmd: &str, out: &str) -> Result<String, String> {
    let out = out.to_lowercase();
    match cmd {
        "pair" if out.contains("successfully paired") => Ok("Paired. Now connect with step 2.".into()),
        "pair" => Err("The phone did not pair. The code and port change each time the pairing screen opens, so type the ones it shows now.".into()),
        // "connected to" and "already connected to"; the failures say "connect to".
        _ if out.contains("connected to") => Ok("Connected. The phone shows up here in a moment.".into()),
        _ if out.contains("authenticate") => Err("The phone did not accept this computer. Pair it first with step 1.".into()),
        _ => Err("The phone did not answer at that address. Check that both are on the same Wi-Fi and the address matches the Wireless debugging screen.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_that_is_there_but_will_not_start_is_not_called_missing() {
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(start_error(false, &e), NO_ADB);
        let blocked = start_error(true, &e);
        assert!(blocked.contains("could not be started"), "{blocked}");
    }

    #[test]
    fn asking_adb_for_nothing_is_an_error_not_a_crash() {
        assert!(wifi(&[]).is_err());
    }

    #[test]
    fn reads_adb_wifi_output() {
        assert!(
            wifi_result(
                "pair",
                "Successfully paired to 192.168.1.5:37145 [guid=adb-R5CT-x]"
            )
            .is_ok()
        );
        assert!(wifi_result("pair", "Failed: Unable to start pairing client.").is_err());
        assert!(wifi_result("connect", "connected to 192.168.1.5:41235").is_ok());
        assert!(wifi_result("connect", "already connected to 192.168.1.5:41235").is_ok());
        assert!(
            wifi_result(
                "connect",
                "failed to connect to '192.168.1.5:41235': refused (10061)"
            )
            .is_err()
        );
        assert!(
            wifi_result(
                "connect",
                "cannot connect to 192.168.1.5:41235: refused (10061)"
            )
            .is_err()
        );
        let auth =
            wifi_result("connect", "failed to authenticate to 192.168.1.5:41235").unwrap_err();
        assert!(auth.contains("Pair it first"));
    }

    #[test]
    fn finds_qr_pairing_services() {
        let (name, password, text) = qr_code();
        assert_eq!(text, format!("WIFI:T:ADB;S:{name};P:{password};;"));
        assert!(password.len() == 10 && password.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(qr_code().1, password);
        // Newer adb drops the trailing dot after the service type.
        let list = "List of discovered mdns services\n\
            adb-R58M-AbCd\t_adb-tls-connect._tcp\t192.168.1.9:40001\n\
            phone-backup-other\t_adb-tls-pairing._tcp.\t192.168.1.9:37001\n\
            phone-backup-abc\t_adb-tls-pairing._tcp.\t192.168.1.5:37145\n\
            adb-R5CT-XyZw\t_adb-tls-connect._tcp\t192.168.1.5:41235\n";
        let pair = find_service(list, "_adb-tls-pairing", &|n, _| n == "phone-backup-abc");
        assert_eq!(pair.as_deref(), Some("192.168.1.5:37145"));
        let connect = find_service(list, "_adb-tls-connect", &|_, a| {
            a.starts_with("192.168.1.5:")
        });
        assert_eq!(connect.as_deref(), Some("192.168.1.5:41235"));
        assert_eq!(
            find_service(list, "_adb-tls-pairing", &|n, _| n == "x"),
            None
        );
    }

    #[test]
    fn a_phone_whose_network_name_has_a_space_is_found() {
        let list = "List of discovered mdns services\n\
            Ann's Pixel\t_adb-tls-connect._tcp\t192.168.1.5:41235\n";
        let connect = find_service(list, "_adb-tls-connect", &|n, _| n == "Ann's Pixel");
        assert_eq!(connect.as_deref(), Some("192.168.1.5:41235"));
    }

    #[test]
    fn adb_that_cannot_look_on_the_wifi_is_heard_on_either_output() {
        let said = |out: &str, err: &str| std::process::Output {
            status: Default::default(),
            stdout: out.into(),
            stderr: err.into(),
        };
        assert!(mdns_off(&said("", "ERROR: mdns daemon unavailable\n")));
        assert!(mdns_off(&said("ERROR: mdns daemon unavailable\n", "")));
        assert!(!mdns_off(&said(
            "mdns daemon version [Openscreen discovery 0.0.0]\n",
            ""
        )));
    }
}
