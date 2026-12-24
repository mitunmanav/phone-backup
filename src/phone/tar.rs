//! Reading the tar stream a phone's `tar -cf -` sends, as it arrives, so a folder of small files
//! comes in one stream instead of one request per file. The stream is only a way to carry the
//! files: each one is written as a file of its own, and no archive is ever kept.
//!
//! The format is the one Android's toybox `tar` writes, as its source shows
//! (<https://android.googlesource.com/platform/external/toybox/+/refs/tags/android-14.0.0_r1/toys/posix/tar.c>,
//! and `toys/pending/tar.c` at the android-6.0.0_r1 to android-13 tags):
//! - 512-byte headers with the GNU magic `ustar ` and zero-padded octal size and time
//!   (`strcpy(hdr.magic, "ustar ")`, `itoo`). The POSIX magic `ustar\0` with its name prefix is
//!   read too.
//! - A name longer than the 100 bytes of a header comes first in a `././@LongLink` entry of type
//!   `L` (`write_longname`); a long link target in one of type `K`. Pax headers (`x`, `g`) are
//!   written only with `--selinux`, which the app never asks for: they are refused.
//! - The data, padded with zeros to a whole block; two blocks of zeros end the archive.
//!
//! The stream comes from the phone, which can send anything: every header is checked (its
//! checksum, magic, numbers and type), a name that could climb out of a folder is refused, and a
//! stream that breaks off or says what no tar says is an error. Which entries were asked for is
//! for the caller to say; nothing here chooses where a file goes.
//!
//! # Which phones have a `tar` to trust
//!
//! What AOSP's sources show (read 2026-12-15):
//! - Every Android from 6 on builds `tar` into toybox and links `/system/bin/tar` to it: `tar` is
//!   in the tool list of `external/toybox/Android.mk` at android-6.0.0_r1, 7.0.0_r1, 8.0.0_r1 and
//!   9.0.0_r1, and in the symlinks of `Android.bp` at android-10.0.0_r1 and 14.0.0_r1
//!   (<https://android.googlesource.com/platform/external/toybox/+/refs/tags/android-6.0.0_r1/Android.mk>).
//!   Up to Android 10 at least it is built from `toys/pending/`, toybox's folder for commands
//!   not finished yet; by Android 14 it is in `toys/posix/`. Android 5 and older are not
//!   supported by this app and were not looked at.
//! - Long names (over 100 bytes): a `L` entry first, in both the Android 9 and the Android 14
//!   `tar.c`. The name prefix field is left empty.
//! - Names that are not ASCII, or hold a line break: written as the bytes they are; `tar.c`
//!   changes only a leading `/` and `..` parts. The app gives it plain names relative to `-C`,
//!   each quoted for the shell, so neither change applies.
//! - A file it cannot read: Android 14's `tar.c` opens the file before writing its header, and
//!   skips it with a message on its error output. Android 9's writes the header first, then
//!   finds it cannot open the file and goes on: the stream then has a header with no data after
//!   it, and every later entry is out of place
//!   (<https://android.googlesource.com/platform/external/toybox/+/refs/tags/android-9.0.0_r1/toys/pending/tar.c>).
//!   A file deleted between being listed and being read ends the same way there.
//! - A file that changes while it is read: both copy as many bytes as `stat` gave before; a file
//!   that shrank may leave the stream out of place. The backup's second look at each file's size
//!   and time after the copy catches the change, as it does for `adb pull`.
//! - adbd's `exec:` service sends the command's error output in the same stream as its output
//!   and does not send its exit code
//!   (<https://android.googlesource.com/platform/packages/modules/adb/+/refs/heads/main/daemon/shell_service.cpp>):
//!   the app sends tar's error output to `/dev/null`, and a stream counts as whole only when it
//!   ends with the archive's two blocks of zeros.
//!
//! So the app never goes by the Android version. Each time a phone is connected it asks the
//! phone's own `tar` once for a small test archive ([`probe_line`]): a file it can read, one it
//! may not read, a name that is not ASCII and one longer than 100 bytes, in the form a backup
//! asks for them. Only a `tar`
//! whose archive is right, and that leaves out the file it cannot read (or reads it, on a phone
//! where adb runs as root), is used. Even then each file whose data begins with a header or a
//! block of zeros is copied again alone ([`Reader::read_first`]), and every file is checked
//! against the size and time the listing gave.

// Numbers in this module come from a phone: arithmetic that could overflow and indexing that
// could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use crate::phone::{Landed, Seal};
use crate::store::Incoming;
use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

/// A tar block: every header and every piece of data is a whole number of them.
pub(crate) const BLOCK: usize = 512;

/// The longest name a `L` entry may give: Linux's `PATH_MAX`.
const NAME_MOST: u64 = 4096;

/// How much data is read at once.
const CHUNK: usize = 64 * 1024;

/// The first block of an entry's data, read before anything is written of it.
pub(crate) struct First {
    block: [u8; BLOCK],
    /// How many of its bytes are the entry's own; the rest is padding.
    len: usize,
    /// It looks like a header or is all zeros: what a tar that wrote a header for a file it then
    /// could not read sends next (the tar of Android 9 and older writes the header before it
    /// opens the file). Such a file is not to be trusted.
    odd: bool,
}

impl First {
    /// The entry's own bytes in it.
    fn data(&self) -> &[u8] {
        self.block.get(..self.len).unwrap_or_default()
    }
}

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A plain file, whose bytes follow.
    File,
    /// A link, folder, device or pipe: no bytes follow.
    Other,
}

/// One entry's header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Its name, as the phone's bytes.
    pub(crate) name: Vec<u8>,
    pub(crate) size: u64,
    /// Seconds since 1970.
    pub(crate) mtime: u64,
    pub(crate) kind: Kind,
}

fn bad(why: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, why.into())
}

/// Reads a tar stream from `R` one entry at a time, never holding more than one block and one
/// chunk of data.
pub(crate) struct Reader<R> {
    from: R,
    /// Bytes of the current entry's data not read yet, and the zeros padding it after them.
    left: u64,
    pad: u64,
    /// Set once the two blocks of zeros came: the archive is over.
    ended: bool,
    /// Where each chunk of data is read, one for every entry of the stream.
    buf: Vec<u8>,
}

impl<R: Read> Reader<R> {
    pub(crate) fn new(from: R) -> Self {
        Reader {
            from,
            left: 0,
            pad: 0,
            ended: false,
            buf: vec![0u8; CHUNK],
        }
    }

    /// The next entry, or None once the archive ended as it should. What was not read of the
    /// entry before is read past first. Err on a stream that is cut short or is not tar.
    pub(crate) fn next_entry(&mut self) -> io::Result<Option<Entry>> {
        if self.left > 0 || self.pad > 0 {
            self.read_data(&mut io::sink())?;
        }
        if self.ended {
            return Ok(None);
        }
        // The name a `L` entry gave the entry after it.
        let mut long: Option<Vec<u8>> = None;
        loop {
            let block = self.block()?;
            if block.iter().all(|&b| b == 0) {
                if long.is_some() {
                    return Err(bad("the archive ended after a long name"));
                }
                if self.block()?.iter().any(|&b| b != 0) {
                    return Err(bad("an empty block in the middle of the archive"));
                }
                self.ended = true;
                return Ok(None);
            }
            let head = Header::parse(&block)?;
            match head.kind {
                b'L' | b'K' => {
                    if head.name != b"././@LongLink" {
                        return Err(bad("a long name entry with a wrong name"));
                    }
                    if head.size > NAME_MOST {
                        return Err(bad("a long name longer than any path"));
                    }
                    let mut name = Vec::new();
                    self.start_data(head.size)?;
                    self.read_data(&mut name)?;
                    // A link target's long name is of no use here: links are not copied.
                    if head.kind == b'L' {
                        if long.is_some() {
                            return Err(bad("two long names for one entry"));
                        }
                        while name.last() == Some(&0) {
                            name.pop();
                        }
                        long = Some(name);
                    }
                }
                b'x' | b'g' => return Err(bad("pax headers are not read")),
                b'0' | 0 | b'7' => {
                    self.start_data(head.size)?;
                    return Ok(Some(Entry {
                        name: long.unwrap_or(head.name),
                        size: head.size,
                        mtime: head.mtime,
                        kind: Kind::File,
                    }));
                }
                b'1'..=b'6' => {
                    // No bytes follow these; a size would put every later header out of place.
                    if head.size != 0 {
                        return Err(bad("a link or folder with a size"));
                    }
                    return Ok(Some(Entry {
                        name: long.unwrap_or(head.name),
                        size: 0,
                        mtime: head.mtime,
                        kind: Kind::Other,
                    }));
                }
                other => return Err(bad(format!("an unknown entry type {other}"))),
            }
        }
    }

    fn start_data(&mut self, size: u64) -> io::Result<()> {
        let block = BLOCK as u64;
        self.left = size;
        self.pad = size
            .checked_next_multiple_of(block)
            .and_then(|whole| whole.checked_sub(size))
            .ok_or_else(|| bad("a size too big for any file"))?;
        Ok(())
    }

    /// Reads the first block of the current entry's data, padding included, whole however small
    /// the pieces it comes in. An empty entry has none, and is not odd.
    fn read_first(&mut self) -> io::Result<First> {
        if self.left == 0 {
            return Ok(First {
                block: [0; BLOCK],
                len: 0,
                odd: false,
            });
        }
        // Data and padding together are a whole number of blocks.
        let block = self.block()?;
        let len = usize::try_from(self.left).map_or(BLOCK, |left| left.min(BLOCK));
        self.left = self.left.saturating_sub(len as u64);
        self.pad = self.pad.saturating_sub(BLOCK.saturating_sub(len) as u64);
        let odd = block.iter().all(|&b| b == 0) || Header::parse(&block).is_ok();
        Ok(First { block, len, odd })
    }

    /// Copies the current entry's data to `out`, then reads past its padding. True when its
    /// first block is odd ([`First`]).
    pub(crate) fn read_data(&mut self, out: &mut dyn Write) -> io::Result<bool> {
        let first = self.read_first()?;
        out.write_all(first.data())?;
        self.read_rest(out)?;
        Ok(first.odd)
    }

    /// Copies what is left of the current entry's data to `out`, then reads past its padding.
    fn read_rest(&mut self, out: &mut dyn Write) -> io::Result<()> {
        while self.left > 0 || self.pad > 0 {
            let from_data = self.left > 0;
            let want = if from_data { self.left } else { self.pad };
            let n = usize::try_from(want).map_or(CHUNK, |w| w.min(CHUNK));
            let part = self.buf.get_mut(..n).ok_or_else(|| bad("wrong length"))?;
            self.from.read_exact(part).map_err(cut)?;
            if from_data {
                out.write_all(part)?;
                self.left = self.left.saturating_sub(n as u64);
            } else {
                self.pad = self.pad.saturating_sub(n as u64);
            }
        }
        Ok(())
    }

    fn block(&mut self) -> io::Result<[u8; BLOCK]> {
        let mut block = [0u8; BLOCK];
        self.from.read_exact(&mut block).map_err(cut)?;
        Ok(block)
    }
}

/// A stream that ends early is cut short, whatever else the error says.
fn cut(e: io::Error) -> io::Error {
    match e.kind() {
        ErrorKind::UnexpectedEof => bad("the stream was cut short"),
        _ => e,
    }
}

/// What a header says.
struct Header {
    name: Vec<u8>,
    size: u64,
    mtime: u64,
    kind: u8,
}

impl Header {
    fn parse(block: &[u8; BLOCK]) -> io::Result<Header> {
        let field = |at: usize, len: usize| {
            block
                .get(at..at.saturating_add(len))
                .ok_or_else(|| bad("wrong length"))
        };
        let said = octal(field(148, 8)?).ok_or_else(|| bad("a header without a checksum"))?;
        // The sum of every byte with the checksum's own field as spaces; old tars added the
        // bytes as signed, so either sum is right.
        let (mut unsigned, mut signed) = (0u64, 0i64);
        for (i, &b) in block.iter().enumerate() {
            let b = if (148..156).contains(&i) { b' ' } else { b };
            unsigned = unsigned.saturating_add(b.into());
            signed = signed.saturating_add((b as i8).into());
        }
        if said != unsigned && i64::try_from(said).ok() != Some(signed) {
            return Err(bad("a header whose checksum is wrong"));
        }
        let magic = field(257, 6)?;
        let posix = magic == b"ustar\0";
        if !posix && magic != b"ustar " {
            return Err(bad("a header that is not ustar"));
        }
        let mut name = until_nul(field(0, 100)?).to_vec();
        // Only POSIX ustar has the name prefix; GNU keeps other things there.
        let prefix = until_nul(field(345, 155)?);
        if posix && !prefix.is_empty() {
            let mut whole = prefix.to_vec();
            whole.push(b'/');
            whole.append(&mut name);
            name = whole;
        }
        Ok(Header {
            name,
            size: octal(field(124, 12)?).ok_or_else(|| bad("a header with a wrong size"))?,
            mtime: octal(field(136, 12)?).ok_or_else(|| bad("a header with a wrong time"))?,
            kind: *block.get(156).ok_or_else(|| bad("wrong length"))?,
        })
    }
}

fn until_nul(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes.get(..end).unwrap_or_default()
}

/// An octal number as tar writes it: spaces before it allowed, then at least one digit, then
/// only spaces and zero bytes. None for anything else, including the base-256 form of numbers
/// too big for octal, which no small file needs.
fn octal(field: &[u8]) -> Option<u64> {
    let start = field.iter().position(|&b| b != b' ')?;
    let digits = field.get(start..)?;
    let end = digits
        .iter()
        .position(|&b| !(b'0'..=b'7').contains(&b))
        .unwrap_or(digits.len());
    let (number, rest) = digits.split_at_checked(end)?;
    if number.is_empty() || rest.iter().any(|&b| b != b' ' && b != 0) {
        return None;
    }
    number.iter().try_fold(0u64, |n, &d| {
        n.checked_mul(8)?
            .checked_add(u64::from(d.checked_sub(b'0')?))
    })
}

/// True when `name` stays inside the folder it is read into: not empty, not starting at the top
/// of a drive (`/`, `C:`), with no `\`, no `..` and no empty part.
pub(crate) fn safe_name(name: &[u8]) -> bool {
    let mut parts = name.split(|&b| b == b'/');
    let first_ok = parts
        .clone()
        .next()
        .is_some_and(|first| !first.contains(&b':'));
    !name.is_empty()
        && first_ok
        && !name.contains(&b'\\')
        && !name.contains(&0)
        && parts.all(|part| !part.is_empty() && part != b"..")
}

/// Where the test archive's folders are made on the phone: a place the adb shell may always
/// write to.
const PROBE_DIR: &str = "/data/local/tmp/pb-tar-probe";

/// The test archive's files, as (name, the word it holds on a line), and the one the shell
/// may not read.
const PROBE_FILES: [(&str, &str); 4] = [
    ("a", "ok"),
    ("b", "no"),
    ("é", "é"),
    (
        "pb-long-name-0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789",
        "long",
    ),
];
const PROBE_UNREADABLE: &str = "b";

/// The shell line that makes the test archive and sends it, as a backup's `tar` line does: with
/// `-C` and plain names. Its folder is made new and removed again. The line's own error output
/// goes to `/dev/null`, as the archive comes on the same stream.
pub(crate) fn probe_line() -> String {
    let quote = crate::phone::sh_quote;
    let made: Vec<String> = PROBE_FILES
        .iter()
        .map(|(name, held)| format!("echo {} > {}", quote(held), quote(name)))
        .collect();
    let names: Vec<String> = PROBE_FILES.iter().map(|(n, _)| quote(n)).collect();
    // Folders left by tests that no longer run go first: the name without a number an older
    // version used, and each name that is ours and a number only, when no program with that
    // number runs. Only folders are removed, so a plain file with one of these names stays.
    // A folder left by an old test whose number equals this shell's own stays there, since
    // /proc/$$ exists: `gone $d` before `mkdir` removes it.
    format!(
        "exec 2>/dev/null; gone() {{ [ ! -d \"$1\" ] || rm -rf \"$1\"; }}; gone {PROBE_DIR}; for o in {PROBE_DIR}.[0-9]*; do n=${{o#{PROBE_DIR}.}}; case $n in *[!0-9]*) ;; *) [ -d /proc/$n ] || gone $o;; esac; done; d={PROBE_DIR}.$$; gone $d; mkdir $d && cd $d && {} && chmod 0 {PROBE_UNREADABLE} && tar -cf - -C $d {}; cd /; gone $d",
        made.join(" && "),
        names.join(" "),
    )
}

/// True when `stream`, what [`probe_line`] sent, is the archive a `tar` to trust sends: each
/// readable file once, whole, with a time, nothing else, and the unreadable one left out (or
/// whole, where adb runs as root and may read it).
pub(crate) fn probe_passed(stream: &[u8]) -> bool {
    let mut reader = Reader::new(stream);
    let mut came: Vec<&str> = Vec::new();
    loop {
        let entry = match reader.next_entry() {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(_) => return false,
        };
        let mut data = Vec::new();
        let Ok(odd) = reader.read_data(&mut data) else {
            return false;
        };
        let file = PROBE_FILES.iter().find(|(name, held)| {
            name.as_bytes() == entry.name && format!("{held}\n").as_bytes() == data
        });
        match file {
            Some((name, _))
                if entry.kind == Kind::File
                    && !odd
                    && entry.mtime > 0
                    && entry.size == data.len() as u64
                    && !came.contains(name) =>
            {
                came.push(name)
            }
            _ => return false,
        }
    }
    PROBE_FILES
        .iter()
        .all(|(name, _)| *name == PROBE_UNREADABLE || came.contains(name))
}

/// A file asked for from a stream: its name in the archive, the size and time the phone's
/// listing gave, where its copy goes (a new file in a staging folder), and how it is sealed as
/// it arrives, if it is.
#[derive(Clone, Debug)]
pub(crate) struct Want<'a> {
    pub(crate) name: Vec<u8>,
    pub(crate) size: u64,
    pub(crate) mtime: i64,
    pub(crate) dest: PathBuf,
    pub(crate) seal: Option<Seal<'a>>,
}

/// Splits the tar stream `from` into the files `wants` asks for, each written to its `dest`,
/// sealed when it says how, and hashed as it arrives, with its time. `landed` gets, for each
/// want in order, its copy, still open: only for an ordinary file whose name, size and time are
/// the listing's and whose data came whole. A want left None was not in the stream, or not as
/// listed, and is to be copied alone. Err when the stream broke off or sent what was not asked
/// for, a name that climbs out, or a file twice: nothing after that is read, and a file it cut
/// short is not left at its `dest`.
pub(crate) fn split(
    from: impl Read,
    wants: &[Want<'_>],
    landed: &mut [Option<Landed>],
) -> Result<(), String> {
    let by_name: HashMap<&[u8], usize> = wants
        .iter()
        .enumerate()
        .map(|(i, w)| (w.name.as_slice(), i))
        .collect();
    let mut seen = vec![false; wants.len()];
    let mut reader = Reader::new(from);
    loop {
        let entry = match reader.next_entry() {
            Ok(Some(entry)) => entry,
            Ok(None) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let shown = String::from_utf8_lossy(&entry.name);
        if !safe_name(&entry.name) {
            return Err(format!("a name that leads out of its folder ({shown})"));
        }
        let Some(&i) = by_name.get(entry.name.as_slice()) else {
            return Err(format!("a file that was not asked for ({shown})"));
        };
        let (Some(want), Some(seen)) = (wants.get(i), seen.get_mut(i)) else {
            return Err("wrong length".into());
        };
        if std::mem::replace(seen, true) {
            return Err(format!("a file that came twice ({shown})"));
        }
        let as_listed = entry.kind == Kind::File
            && entry.size == want.size
            && i64::try_from(entry.mtime).ok() == Some(want.mtime);
        if !as_listed {
            // Read past by the next entry; this file is copied alone.
            continue;
        }
        let copy = land(&mut reader, want).map_err(|e| e.to_string())?;
        if let Some(slot) = landed.get_mut(i) {
            *slot = copy;
        }
    }
}

/// Writes the current entry's data to `want`'s `dest`, sealed on the way when `want` says how,
/// hashing it as it is written, and gives the copy, still open, with its time set. None, with
/// no file made, when its data looks like what a tar sends for a file it could not read: the next
/// entry reads past it. Err, with nothing left at `dest`, when the stream broke off.
fn land<R: Read>(reader: &mut Reader<R>, want: &Want<'_>) -> io::Result<Option<Landed>> {
    let time = u64::try_from(want.mtime)
        .ok()
        .and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs)));
    let Some(time) = time else {
        // A time no file here can have: copied alone, as adb copies it.
        return Ok(None);
    };
    let first = reader.read_first()?;
    if first.odd {
        return Ok(None);
    }
    let file = crate::disk::create_copy(&want.dest)?;
    let write = || {
        let mut copy = Incoming::new(file, want.seal, false)?;
        copy.write_all(first.data())?;
        reader.read_rest(&mut copy)?;
        // All of its data came: only now does a sealed copy get its end.
        let (file, sums) = copy.finish()?;
        file.set_modified(time)?;
        Ok(Some(Landed {
            file,
            sum: sums.sum,
            sealed: want.seal.is_some(),
        }))
    };
    let kept: io::Result<Option<Landed>> = write();
    if kept.is_err() {
        let _ = fs::remove_file(&want.dest);
    }
    kept
}

/// For the fuzz targets in fuzz/: reads any bytes as a phone's tar stream, to its end.
#[cfg(feature = "fuzzing")]
pub fn fuzz_tar(bytes: &[u8]) {
    let mut reader = Reader::new(bytes);
    while let Ok(Some(entry)) = reader.next_entry() {
        let _ = safe_name(&entry.name);
        if reader.read_data(&mut io::sink()).is_err() {
            break;
        }
    }
}

#[cfg(test)]
pub(crate) mod write {
    //! A tar stream as a phone's toybox writes one, for tests.

    use super::BLOCK;

    /// A header for `name`, of type `kind`, `size` bytes and the time `mtime`.
    pub(crate) fn header(name: &[u8], kind: u8, size: u64, mtime: u64) -> Vec<u8> {
        let mut out = Vec::new();
        if name.len() > 100 {
            let mut long = name.to_vec();
            long.push(0);
            out.extend(header(b"././@LongLink", b'L', long.len() as u64, 0));
            out.extend(padded(&long));
        }
        let mut h = [0u8; BLOCK];
        let short = &name[..name.len().min(100)];
        h[..short.len()].copy_from_slice(short);
        h[100..108].copy_from_slice(b"0000644\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
        h[136..148].copy_from_slice(format!("{mtime:011o}\0").as_bytes());
        h[156] = kind;
        h[257..265].copy_from_slice(b"ustar  \0");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend(h);
        out
    }

    /// `bytes` padded with zeros to a whole block.
    pub(crate) fn padded(bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        out.resize(bytes.len().next_multiple_of(BLOCK), 0);
        out
    }

    /// A plain file's entry.
    pub(crate) fn file(name: &str, bytes: &[u8], mtime: u64) -> Vec<u8> {
        let mut out = header(name.as_bytes(), b'0', bytes.len() as u64, mtime);
        out.extend(padded(bytes));
        out
    }

    /// The two blocks of zeros that end an archive.
    pub(crate) fn end() -> Vec<u8> {
        vec![0; 2 * BLOCK]
    }

    /// What a phone's tar does with the test archive's file it may not read.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Unreadable {
        /// Leaves it out, as Android 14's does.
        Skipped,
        /// Reads it: adb runs as root.
        Read,
        /// Writes its header and no data, as Android 9's does.
        HeaderOnly,
    }

    /// What a phone's tar sends for [`super::probe_line`].
    pub(crate) fn probe_answer(how: Unreadable) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, held) in super::PROBE_FILES {
            let held = format!("{held}\n");
            match (name == super::PROBE_UNREADABLE, how) {
                (true, Unreadable::Skipped) => {}
                (true, Unreadable::HeaderOnly) => out.extend(header(
                    name.as_bytes(),
                    b'0',
                    held.len() as u64,
                    1_700_000_000,
                )),
                _ => out.extend(file(name, held.as_bytes(), 1_700_000_000)),
            }
        }
        out.extend(end());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::write::*;
    use super::*;

    fn all(bytes: &[u8]) -> io::Result<Vec<(Entry, Vec<u8>, bool)>> {
        let mut reader = Reader::new(bytes);
        let mut out = Vec::new();
        while let Some(entry) = reader.next_entry()? {
            let mut data = Vec::new();
            let odd = reader.read_data(&mut data)?;
            out.push((entry, data, odd));
        }
        Ok(out)
    }

    #[test]
    fn files_come_with_their_names_sizes_times_and_bytes() {
        let long = format!("{}/é\nnew line.txt", "d".repeat(120));
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut tar = file("a.txt", b"hello", 1_700_000_000);
        tar.extend(file(&long, b"x", 5));
        tar.extend(file("empty", b"", 6));
        tar.extend(file("big.bin", &big, 7));
        tar.extend(end());

        let got = all(&tar).unwrap();

        let names: Vec<_> = got.iter().map(|(e, ..)| e.name.clone()).collect();
        assert_eq!(
            names,
            [
                b"a.txt".to_vec(),
                long.into_bytes(),
                b"empty".to_vec(),
                b"big.bin".to_vec()
            ]
        );
        assert_eq!((got[0].0.size, got[0].0.mtime), (5, 1_700_000_000));
        assert_eq!(got[0].1, b"hello");
        assert_eq!(got[3].1, big);
        assert!(got.iter().all(|(e, _, odd)| e.kind == Kind::File && !odd));
    }

    #[test]
    fn a_small_file_after_a_big_one_comes_with_only_its_own_bytes() {
        let big: Vec<u8> = (0..150_000u32).map(|i| (i % 253) as u8).collect();
        let mut tar = file("big.bin", &big, 7);
        tar.extend(file("small.txt", b"hi", 8));
        // A file whose bytes start with zeros, read after others into the same buffer.
        tar.extend(file("zeros", &[0; 600], 9));
        tar.extend(file("after.txt", b"after", 10));
        tar.extend(end());

        let got = all(&tar).unwrap();

        let data: Vec<&[u8]> = got.iter().map(|(_, d, _)| d.as_slice()).collect();
        assert_eq!(data, [&big[..], b"hi", &[0; 600], b"after"]);
        let odd: Vec<bool> = got.iter().map(|(.., odd)| *odd).collect();
        assert_eq!(odd, [false, false, true, false]);
    }

    #[test]
    fn the_posix_name_prefix_is_read() {
        let mut h = header(b"name.txt", b'0', 0, 1);
        h[257..265].copy_from_slice(b"ustar\x0000");
        h[345..351].copy_from_slice(b"folder");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        h.extend(end());

        assert_eq!(all(&h).unwrap()[0].0.name, b"folder/name.txt");
    }

    #[test]
    fn a_stream_cut_anywhere_is_an_error() {
        let mut tar = file("a.txt", &[1; 700], 1);
        tar.extend(file("b.txt", b"b", 1));
        tar.extend(end());

        for len in 0..tar.len() {
            assert!(all(&tar[..len]).is_err(), "cut at {len}");
        }
        assert!(all(&tar).is_ok());
    }

    #[test]
    fn a_header_that_is_not_right_is_an_error() {
        let good = file("a.txt", b"abc", 1);
        let mut wrong_sum = good.clone();
        wrong_sum[0] = b'b';
        let mut not_ustar = good.clone();
        not_ustar[257] = b'x';
        let mut pax = header(b"a.txt", b'x', 3, 1);
        pax.extend(padded(b"abc"));
        let mut letters = good.clone();
        letters[124..136].copy_from_slice(b"00000000009\0");
        let unknown = header(b"a.txt", b'Z', 0, 1);
        let link_with_size = header(b"a.txt", b'2', 3, 1);
        let mut one_empty = vec![0; BLOCK];
        one_empty.extend(good.clone());

        for (what, mut tar) in [
            ("checksum", wrong_sum),
            ("magic", not_ustar),
            ("pax", pax),
            ("size", letters),
            ("type", unknown),
            ("link size", link_with_size),
            ("one empty block", one_empty),
        ] {
            tar.extend(end());
            let e = all(&tar).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::InvalidData, "{what}");
        }
    }

    #[test]
    fn a_header_with_no_data_after_it_is_seen() {
        // The tar of Android 9 and older writes a header, then finds it cannot read the file and
        // goes on to the next one: the next header comes where the data should.
        for next in [file("b.txt", b"bbb", 1), end()] {
            let mut tar = header(b"a.txt", b'0', 3, 1);
            tar.extend(next.clone());
            tar.extend(end());

            let mut reader = Reader::new(&tar[..]);
            reader.next_entry().unwrap();
            let odd = reader.read_data(&mut io::sink()).unwrap();

            assert!(odd);
        }
    }

    /// What is asked for so that `files` come as listed, into `dir`.
    fn wants_of<'a>(files: &[(&str, Vec<u8>)], dir: &std::path::Path) -> Vec<Want<'a>> {
        let want = |(name, bytes): &(&str, Vec<u8>)| Want {
            name: name.as_bytes().to_vec(),
            size: bytes.len() as u64,
            mtime: 1_700_000_000,
            dest: dir.join(name),
            seal: None,
        };
        files.iter().map(want).collect()
    }

    fn archive(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, bytes) in files {
            tar.extend(file(name, bytes, 1_700_000_000));
        }
        tar.extend(end());
        tar
    }

    fn nothing_landed(n: usize) -> Vec<Option<Landed>> {
        std::iter::repeat_with(|| None).take(n).collect()
    }

    #[test]
    fn no_file_is_made_for_data_that_starts_with_zeros_or_a_header() {
        let mut inner = file("in.txt", b"inside", 1);
        inner.extend(end());
        let files = [
            ("zeros", vec![0; 200_000]),
            ("few-zeros", vec![0; 3]),
            ("inner.tar", inner),
            ("good.txt", b"good".to_vec()),
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut landed = nothing_landed(files.len());

        split(
            &archive(&files)[..],
            &wants_of(&files, dir.path()),
            &mut landed,
        )
        .unwrap();

        let came: Vec<bool> = landed.iter().map(Option::is_some).collect();
        assert_eq!(came, [false, false, false, true]);
        assert_eq!(fs::read(dir.path().join("good.txt")).unwrap(), b"good");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(crate::disk::opened_under(dir.path()), 1);
    }

    /// A stream that gives at most `most` bytes at a time.
    struct Pieces<'a> {
        bytes: &'a [u8],
        most: usize,
    }

    impl Read for Pieces<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.most);
            self.bytes.read(&mut buf[..n])
        }
    }

    #[test]
    fn files_and_their_sums_are_right_however_the_stream_is_cut_in_pieces() {
        use crate::{password, store};
        let sizes = [
            0,
            1,
            BLOCK - 1,
            BLOCK,
            BLOCK + 1,
            2 * BLOCK,
            CHUNK,
            CHUNK + BLOCK,
            CHUNK + BLOCK + 1,
            200_000,
        ];
        let names: Vec<String> = sizes.iter().map(|n| format!("{n}.bin")).collect();
        let files: Vec<(&str, Vec<u8>)> = names
            .iter()
            .zip(sizes)
            .map(|(name, n)| (name.as_str(), (0..n).map(|i| (i % 251) as u8 + 1).collect()))
            .collect();
        let tar = archive(&files);
        let top = tempfile::tempdir().unwrap();
        let root = top.path();
        password::set_password(root, "pw", password::Scope::All).unwrap();
        let key = store::seal_in(root, &root.join("files/a"))
            .unwrap()
            .unwrap();

        for most in [1, 7, BLOCK - 1, BLOCK, BLOCK + 1, CHUNK, usize::MAX] {
            for sealed in [false, true] {
                let dir = root.join("files").join(format!("{most}-{sealed}"));
                fs::create_dir_all(&dir).unwrap();
                let mut wants = wants_of(&files, &dir);
                for want in &mut wants {
                    if sealed {
                        want.dest.as_mut_os_string().push(".pbenc");
                    }
                }
                let places: Vec<PathBuf> = wants.iter().map(|w| w.dest.clone()).collect();
                for (want, at) in wants.iter_mut().zip(&places) {
                    want.seal = sealed.then_some((&key, at.as_path()));
                }
                let mut landed = nothing_landed(files.len());

                let from = Pieces { bytes: &tar, most };
                split(from, &wants, &mut landed).unwrap();

                for (((name, bytes), at), copy) in files.iter().zip(&places).zip(landed) {
                    let what = format!("{name} in pieces of {most}, sealed: {sealed}");
                    let copy = copy.unwrap();
                    assert_eq!(copy.sealed, sealed, "{what}");
                    assert_eq!(copy.sum, crate::backup::sha256(at).unwrap(), "{what}");
                    assert!(*store::read_file(at).unwrap() == *bytes, "{what}");
                }
            }
        }
        password::forget(root);
    }

    #[test]
    fn links_and_folders_have_no_data() {
        let mut tar = header(b"link", b'2', 0, 1);
        tar.extend(header(b"dir/", b'5', 0, 1));
        tar.extend(file("a", b"a", 1));
        tar.extend(end());

        let got = all(&tar).unwrap();

        let kinds: Vec<_> = got.iter().map(|(e, ..)| e.kind).collect();
        assert_eq!(kinds, [Kind::Other, Kind::Other, Kind::File]);
    }

    #[test]
    fn names_that_climb_out_are_not_safe() {
        for name in [
            &b""[..],
            b"/etc/passwd",
            b"../a",
            b"a/../../b",
            b"a/..",
            b"C:/a",
            b"C:a",
            b"a\\b",
            b"a//b",
            b"a\0b",
        ] {
            assert!(!safe_name(name), "{}", String::from_utf8_lossy(name));
        }
        for name in [
            &b"a.txt"[..],
            b"a/b c.jpg",
            "é\n.txt".as_bytes(),
            b"..a",
            b"a/b:c",
        ] {
            assert!(safe_name(name), "{}", String::from_utf8_lossy(name));
        }
    }

    #[test]
    fn a_tar_that_skips_or_reads_what_it_may_not_read_passes_the_probe() {
        assert!(PROBE_FILES.iter().any(|(name, _)| name.len() > 100));
        assert!(PROBE_FILES.iter().any(|(name, _)| !name.is_ascii()));
        assert!(probe_passed(&probe_answer(Unreadable::Skipped)));
        assert!(probe_passed(&probe_answer(Unreadable::Read)));
    }

    #[test]
    fn a_tar_that_answers_the_probe_wrong_is_not_used() {
        let good = probe_answer(Unreadable::Skipped);
        let mut extra = good[..good.len() - 2 * BLOCK].to_vec();
        extra.extend(file("c", b"c\n", 1));
        extra.extend(end());
        let mut wrong = good.clone();
        let at = good.windows(3).position(|w| w == b"ok\n").unwrap();
        wrong[at] = b'O';
        let mut twice = good[..good.len() - 2 * BLOCK].to_vec();
        twice.extend(file("a", b"ok\n", 1));
        twice.extend(end());
        let no_time = {
            let mut t = Vec::new();
            for (name, held) in PROBE_FILES.iter().filter(|(n, _)| *n != "b") {
                t.extend(file(name, format!("{held}\n").as_bytes(), 0));
            }
            t.extend(end());
            t
        };

        for (what, stream) in [
            ("header only", probe_answer(Unreadable::HeaderOnly)),
            ("nothing", Vec::new()),
            ("no end", good[..good.len() - 2 * BLOCK].to_vec()),
            ("one missing", good[BLOCK * 2..].to_vec()),
            ("extra", extra),
            ("wrong bytes", wrong),
            ("twice", twice),
            ("no time", no_time),
            ("not tar", b"tar: not found\n".to_vec()),
        ] {
            assert!(!probe_passed(&stream), "{what}");
        }
    }

    #[test]
    fn the_probe_line_makes_each_file_and_quotes_each_name() {
        let line = probe_line();

        assert!(line.starts_with("exec 2>/dev/null; "));
        assert!(line.contains(
            "exec 2>/dev/null; gone() { [ ! -d \"$1\" ] || rm -rf \"$1\"; }; gone /data/local/tmp/pb-tar-probe; for o in /data/local/tmp/pb-tar-probe.[0-9]*; do n=${o#/data/local/tmp/pb-tar-probe.}; case $n in *[!0-9]*) ;; *) [ -d /proc/$n ] || gone $o;; esac; done; d=/data/local/tmp/pb-tar-probe.$$; gone $d; mkdir $d && cd $d && "
        ));
        assert!(line.contains("chmod 0 b && tar -cf - -C $d 'a' 'b' 'é' 'pb-long-name-"));
        assert!(line.ends_with("; cd /; gone $d"));
    }

    #[cfg(unix)]
    #[test]
    fn the_probe_line_removes_old_folders_but_not_one_of_a_running_test() {
        let dir = tempfile::Builder::new().prefix("pb-").tempdir().unwrap();
        let old = dir.path().join("pb-tar-probe");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("left.txt"), "old").unwrap();
        let gone = dir.path().join("pb-tar-probe.999999999");
        fs::create_dir(&gone).unwrap();
        let plain = dir.path().join("pb-tar-probe.999999998");
        fs::write(&plain, "a file with a test's name").unwrap();
        let running = dir
            .path()
            .join(format!("pb-tar-probe.{}", std::process::id()));
        fs::create_dir(&running).unwrap();
        let notes = dir.path().join("pb-tar-probe.notes");
        fs::write(&notes, "not a test's").unwrap();
        for name in ["pb-tar-probe.1-notes", "pb-tar-probe.1.999999999"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let line = probe_line().replace("/data/local/tmp", dir.path().to_str().unwrap());

        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(line)
            .output()
            .unwrap();

        assert!(probe_passed(&out.stdout));
        assert!(!old.exists());
        assert!(!gone.exists());
        assert!(plain.exists());
        assert!(running.exists());
        assert!(notes.exists());
        let mut left: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        let mut stay = [
            format!("pb-tar-probe.{}", std::process::id()),
            "pb-tar-probe.notes".to_string(),
            "pb-tar-probe.1-notes".to_string(),
            "pb-tar-probe.1.999999999".to_string(),
            "pb-tar-probe.999999998".to_string(),
        ];
        stay.sort();
        assert_eq!(left, stay);
    }

    #[cfg(unix)]
    #[test]
    fn the_probe_line_leaves_a_plain_file_with_the_old_folder_name() {
        let dir = tempfile::Builder::new().prefix("pb-").tempdir().unwrap();
        let file = dir.path().join("pb-tar-probe");
        fs::write(&file, "not a folder").unwrap();
        let line = probe_line().replace("/data/local/tmp", dir.path().to_str().unwrap());

        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(line)
            .output()
            .unwrap();

        assert!(probe_passed(&out.stdout));
        assert_eq!(fs::read(&file).unwrap(), b"not a folder");
        let left: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["pb-tar-probe".to_string()]);
    }

    #[test]
    fn octal_numbers_are_read_as_tar_writes_them() {
        assert_eq!(octal(b"00000000017\0"), Some(15));
        assert_eq!(octal(b"     17 \0\0\0\0"), Some(15));
        assert_eq!(octal(b"\0\0\0\0"), None);
        assert_eq!(octal(b"0018"), None);
        assert_eq!(octal(b"17 1"), None);
        assert_eq!(octal(&[0x80, 0, 0, 0, 0, 0, 0, 1]), None);
        assert_eq!(octal(b"7777777777777777777777777"), None);
    }
}
