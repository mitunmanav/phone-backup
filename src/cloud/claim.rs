//! The lock that keeps two computers from sending the same backup to one cloud at once, like
//! `disk::lock_backup` does on a drive: `cloud.lock` in the backup's folder in the cloud names
//! the computer sending and when it last said it still was.

use crate::cloud::error::CloudError;
use crate::cloud::remote::{NoResume, Remote};
use serde_json::{Value, json};
use std::io::Cursor;

/// The lock's file name, at the top of the backup's folder in the cloud.
pub const CLOUD_LOCK: &str = "cloud.lock";

/// After this long without a word, a lock is taken as left behind by a computer that was
/// switched off mid-send.
const STALE: i64 = 6 * 3600;

/// A lock this computer holds on one backup's folder in the cloud.
pub struct Claim<'a> {
    cloud: &'a dyn Remote,
    path: String,
    id: String,
    computer: String,
}

impl<'a> Claim<'a> {
    /// Takes the lock on the backup folder `folder` for the computer `computer`, at the time
    /// `now` (seconds since 1970). Refused while another computer holds a lock that is not
    /// stale.
    pub fn take(
        cloud: &'a dyn Remote,
        folder: &str,
        computer: &str,
        now: i64,
    ) -> Result<Claim<'a>, CloudError> {
        let path = format!("{folder}/{CLOUD_LOCK}");
        if let Some(held) = read(cloud, &path)?
            && !held["released"].as_bool().unwrap_or(false)
            && now - held["since"].as_i64().unwrap_or(0) < STALE
            // This computer's own lock, left by a send cut off before it could let go: the send
            // here holds the backup's own lock on this computer, so no other send of it runs.
            && held["computer"].as_str() != Some(computer)
        {
            let other = held["computer"].as_str().unwrap_or("another computer");
            return Err(CloudError::Other(format!(
                "{other} is sending this backup to {} now. Try again once it is done.",
                cloud.kind().name()
            )));
        }
        let id = crate::cloud::signin::new_state().map_err(CloudError::Other)?;
        let claim = Claim {
            cloud,
            path,
            id,
            computer: computer.to_string(),
        };
        claim.write(now, false)?;
        // Read back: of two computers that wrote at once, only the one whose lock stayed goes on.
        match read(cloud, &claim.path)? {
            Some(held) if held["id"].as_str() == Some(&claim.id) => Ok(claim),
            _ => Err(CloudError::Other(format!(
                "Another computer started sending this backup to {} at the same moment. Try again once it is done.",
                cloud.kind().name()
            ))),
        }
    }

    /// Says again that the send goes on, so a long send is not taken for a stale one.
    pub fn renew(&self, now: i64) -> Result<(), CloudError> {
        self.write(now, false)
    }

    /// Lets the next send in, from this computer or another.
    pub fn release(self, now: i64) -> Result<(), CloudError> {
        self.write(now, true)
    }

    fn write(&self, now: i64, released: bool) -> Result<(), CloudError> {
        let body = json!({
            "computer": self.computer,
            "id": self.id,
            "since": now,
            "released": released,
        })
        .to_string()
        .into_bytes();
        let len = body.len() as u64;
        self.cloud
            .upload(&self.path, &mut Cursor::new(body), len, &NoResume, &|_| {})
            .map(drop)
    }
}

/// The lock at `path`, or None when there is none or it does not read.
fn read(cloud: &dyn Remote, path: &str) -> Result<Option<Value>, CloudError> {
    let parent = crate::cloud::remote::parent(path);
    if !cloud.list(parent)?.iter().any(|e| e.rel == path) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    cloud.download(path, 0, &mut bytes)?;
    Ok(serde_json::from_slice(&bytes).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::remote::fake::FakeCloud;

    #[test]
    fn a_second_computer_waits_until_the_first_is_done() {
        let cloud = FakeCloud::default();

        let first = Claim::take(&cloud, "Pixel_1", "DESK", 1000).unwrap();
        let e = Claim::take(&cloud, "Pixel_1", "LAPTOP", 1060)
            .err()
            .unwrap();
        assert_eq!(
            e.to_string(),
            "DESK is sending this backup to Google Drive now. Try again once it is done."
        );
        // Another backup is not held up.
        assert!(Claim::take(&cloud, "Galaxy_2", "LAPTOP", 1060).is_ok());

        first.release(2000).unwrap();
        assert!(Claim::take(&cloud, "Pixel_1", "LAPTOP", 2001).is_ok());
    }

    #[test]
    fn a_lock_this_computer_left_behind_does_not_hold_up_its_next_send() {
        let cloud = FakeCloud::default();
        drop(Claim::take(&cloud, "Pixel_1", "DESK", 1000).unwrap());

        assert!(Claim::take(&cloud, "Pixel_1", "DESK", 1001).is_ok());
    }

    #[test]
    fn a_lock_left_by_a_computer_switched_off_mid_send_goes_stale() {
        let cloud = FakeCloud::default();
        let left = Claim::take(&cloud, "Pixel_1", "DESK", 1000).unwrap();
        left.renew(5000).unwrap();
        drop(left);

        assert!(Claim::take(&cloud, "Pixel_1", "LAPTOP", 5000 + STALE - 1).is_err());
        assert!(Claim::take(&cloud, "Pixel_1", "LAPTOP", 5000 + STALE).is_ok());
    }
}
