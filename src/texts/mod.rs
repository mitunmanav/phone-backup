//! Messages on the live phone, from this computer: conversations read, texts written and sent, and
//! old messages deleted from the phone once a copy of each is kept in its backup. Nothing is sent
//! or deleted unless the user presses the button for it.

// Rows come from a phone or a backup, which can hold anything: arithmetic that could overflow and
// indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod delete;
mod kept;
mod read;
mod send;

pub use delete::{Deleted, delete, months_ago, old_ones, older_than, put_back};
pub use kept::{Kept, kept};
pub use read::{Chat, Message, Texts, read, when};
pub use send::{MOST, Outcome, Sent, Sim, number_has, numbers_in, parts, same_number, send, sims};

/// What a job on the phone's messages brings back for the Phone page.
pub enum News {
    Read(Texts),
    /// The phone's messages, and the old ones among them that the checked backup has.
    Old(Texts, Vec<Message>),
    Deleted(Deleted),
    Sims(Vec<Sim>),
    Sent(Sent),
    Kept(Vec<Kept>),
}
