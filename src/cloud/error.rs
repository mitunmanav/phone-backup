//! What can go wrong with a cloud copy, in words the user can act on.

use std::fmt;

/// Why a cloud job stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudError {
    /// The company cancelled the saved sign-in (the user removed the app on the company's page,
    /// changed their password, or it was not used for a long time).
    SignInAgain(&'static str),
    /// The cloud has no room for what is left to send.
    Full {
        company: &'static str,
        needed: u64,
        free: u64,
    },
    /// Stop was pressed.
    Stopped,
    /// The backup has a password that was not entered this session.
    Locked,
    /// Anything else, in words for the user.
    Other(String),
}

impl fmt::Display for CloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloudError::SignInAgain(company) => write!(
                f,
                "{company} no longer accepts the saved sign-in. Sign in again in Settings > Cloud."
            ),
            CloudError::Full {
                company,
                needed,
                free,
            } => write!(
                f,
                "Your {company} storage is full: {} more is needed and {} is free. Nothing already there was harmed. Free up space there, then press Try again.",
                crate::words::size(*needed),
                crate::words::size(*free)
            ),
            CloudError::Stopped => f.write_str(
                "You stopped the send. Files sent so far are kept in the cloud; the next send carries on.",
            ),
            CloudError::Locked => f.write_str(&crate::job::JobError::Locked.to_string()),
            CloudError::Other(words) => f.write_str(words),
        }
    }
}

impl std::error::Error for CloudError {}

impl From<CloudError> for String {
    fn from(e: CloudError) -> String {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_cloud_says_how_much_is_needed() {
        let e = CloudError::Full {
            company: "Google",
            needed: 3_000_000_000,
            free: 512_000_000,
        };
        let words = e.to_string();
        assert!(
            words.starts_with("Your Google storage is full: 3.0 GB more"),
            "{words}"
        );
        assert!(
            words.contains("Nothing already there was harmed"),
            "{words}"
        );
    }
}
