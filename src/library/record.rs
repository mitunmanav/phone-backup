//! A run's `run.json` and the lines of its `run.log` as typed data. Each entry is read straight
//! into its own fields and written straight from them, so no tree of the whole file is ever held
//! in memory. Read as leniently as such a tree was: a field holding another kind of value than
//! the app writes reads as missing, and a key given twice takes its last value.

use crate::disk::BackupRel;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use std::fmt;

/// A field's value, kept only as the kinds of value the app writes: text, a whole number or
/// true or false. Anything else reads as `Other`.
#[derive(Debug, Default)]
pub(super) enum Scalar {
    Str(String),
    U64(u64),
    I64(i64),
    Bool(bool),
    #[default]
    Other,
}

impl Scalar {
    pub(super) fn str(self) -> Option<String> {
        match self {
            Scalar::Str(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn u64(&self) -> Option<u64> {
        match *self {
            Scalar::U64(n) => Some(n),
            Scalar::I64(n) => u64::try_from(n).ok(),
            _ => None,
        }
    }

    pub(super) fn i64(&self) -> Option<i64> {
        match *self {
            Scalar::U64(n) => i64::try_from(n).ok(),
            Scalar::I64(n) => Some(n),
            _ => None,
        }
    }

    fn bool(&self) -> Option<bool> {
        match *self {
            Scalar::Bool(b) => Some(b),
            _ => None,
        }
    }
}

/// The visit methods for the kinds of value a field does not take: each reads as the field's
/// default. Lists and objects are read past without keeping anything.
macro_rules! other_kinds_read_as_default {
    ($($skip:ident),*) => {
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Default::default())
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Default::default())
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Default::default())
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Default::default())
        }
        fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Default::default())
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Default::default())
        }
        $(other_kinds_read_as_default!(@ $skip);)*
    };
    (@ seq) => {
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(Default::default())
        }
    };
    (@ map) => {
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Default::default())
        }
    };
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Scalar;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any value")
            }
            fn visit_bool<E: de::Error>(self, b: bool) -> Result<Scalar, E> {
                Ok(Scalar::Bool(b))
            }
            fn visit_i64<E: de::Error>(self, n: i64) -> Result<Scalar, E> {
                Ok(Scalar::I64(n))
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Scalar, E> {
                Ok(Scalar::U64(n))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Scalar, E> {
                Ok(Scalar::Str(s.to_string()))
            }
            fn visit_string<E: de::Error>(self, s: String) -> Result<Scalar, E> {
                Ok(Scalar::Str(s))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Scalar, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Scalar::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Scalar, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Scalar::Other)
            }
        }
        d.deserialize_any(V)
    }
}

/// The keys the app writes in a record or a log line; any other is read past.
enum Key {
    Path,
    Size,
    Sha256,
    Started,
    Seq,
    When,
    How,
    Finished,
    PhoneTimes,
    Added,
    Replaced,
    Gone,
    Other,
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Key;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a key")
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Key, E> {
                Ok(match s {
                    "path" => Key::Path,
                    "size" => Key::Size,
                    "sha256" => Key::Sha256,
                    "started" => Key::Started,
                    "seq" => Key::Seq,
                    "when" => Key::When,
                    "how" => Key::How,
                    "finished" => Key::Finished,
                    "phone_times" => Key::PhoneTimes,
                    "added" => Key::Added,
                    "replaced" => Key::Replaced,
                    "gone" => Key::Gone,
                    _ => Key::Other,
                })
            }
        }
        d.deserialize_str(V)
    }
}

/// A file in a record's or a log line's `added` or `replaced`: its path inside the backup as
/// written (checked by whoever uses it), size and SHA-256. Anything but an object reads as one
/// with no path.
#[derive(Debug, Default)]
pub(super) struct Entry {
    pub(super) path: Option<String>,
    pub(super) size: Option<u64>,
    pub(super) sum: Option<String>,
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Entry;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a file")
            }
            other_kinds_read_as_default!(seq);
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Entry, A::Error> {
                let mut e = Entry::default();
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Path => e.path = map.next_value::<Scalar>()?.str(),
                        Key::Size => e.size = map.next_value::<Scalar>()?.u64(),
                        Key::Sha256 => e.sum = map.next_value::<Scalar>()?.str(),
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(e)
            }
        }
        d.deserialize_any(V)
    }
}

/// A list; anything but a list reads as an empty one.
pub(super) struct List<T>(pub(super) Vec<T>);

impl<T> Default for List<T> {
    fn default() -> Self {
        List(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for List<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = List<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a list")
            }
            other_kinds_read_as_default!(map);
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<List<T>, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(List(items))
            }
        }
        d.deserialize_any(V(std::marker::PhantomData))
    }
}

/// Reads a [`Scalar`] with the same validation (such as UTF-16 surrogates in strings) without
/// allocating.
#[derive(Default)]
struct CheckScalar;

impl<'de> Deserialize<'de> for CheckScalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = CheckScalar;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any value")
            }
            other_kinds_read_as_default!(seq, map);
        }
        d.deserialize_any(V)
    }
}

/// Reads an [`Entry`] with the same field validation as [`Entry`] without allocating.
#[derive(Default)]
struct CheckEntry;

impl<'de> Deserialize<'de> for CheckEntry {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = CheckEntry;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a file")
            }
            other_kinds_read_as_default!(seq);
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<CheckEntry, A::Error> {
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Path | Key::Size | Key::Sha256 => {
                            map.next_value::<CheckScalar>()?;
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(CheckEntry)
            }
        }
        d.deserialize_any(V)
    }
}

/// Reads a [`List`] with the same element validation as [`List`] without keeping its items.
struct CheckList<T>(std::marker::PhantomData<T>);

impl<T> Default for CheckList<T> {
    fn default() -> Self {
        CheckList(std::marker::PhantomData)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for CheckList<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = CheckList<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a list")
            }
            other_kinds_read_as_default!(map);
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<CheckList<T>, A::Error> {
                while seq.next_element::<T>()?.is_some() {}
                Ok(CheckList(std::marker::PhantomData))
            }
        }
        d.deserialize_any(V(std::marker::PhantomData))
    }
}

/// What of a record is read: all of it, or only the one field a caller needs, the rest read
/// past without keeping anything.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Want {
    All,
    Seq,
    Gone,
    Started,
}

/// A run's `run.json` as written, its paths not yet checked.
#[derive(Default)]
pub(super) struct Record {
    pub(super) started: Option<i64>,
    pub(super) seq: Option<u64>,
    pub(super) how: Option<String>,
    pub(super) finished: Option<bool>,
    pub(super) phone_times: Option<bool>,
    pub(super) added: Vec<Entry>,
    pub(super) replaced: Vec<Entry>,
    pub(super) gone: Vec<Scalar>,
}

impl<'de> DeserializeSeed<'de> for Want {
    type Value = Record;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Record, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Want {
    type Value = Record;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a run's record")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Record, A::Error> {
        let all = self == Want::All;
        let mut r = Record::default();
        while let Some(key) = map.next_key::<Key>()? {
            match key {
                Key::Seq if all || matches!(self, Want::Seq | Want::Started) => {
                    r.seq = map.next_value::<Scalar>()?.u64();
                }
                Key::Gone if all || self == Want::Gone => {
                    r.gone = map.next_value::<List<Scalar>>()?.0;
                }
                Key::Started if all || self == Want::Started => {
                    r.started = map.next_value::<Scalar>()?.i64();
                }
                Key::How if all => r.how = map.next_value::<Scalar>()?.str(),
                Key::Finished if all => r.finished = map.next_value::<Scalar>()?.bool(),
                Key::PhoneTimes if all => r.phone_times = map.next_value::<Scalar>()?.bool(),
                Key::Added if all => r.added = map.next_value::<List<Entry>>()?.0,
                Key::Replaced if all => r.replaced = map.next_value::<List<Entry>>()?.0,
                Key::How | Key::Finished | Key::PhoneTimes if self == Want::Started => {
                    map.next_value::<CheckScalar>()?;
                }
                Key::Gone if self == Want::Started => {
                    map.next_value::<CheckList<CheckScalar>>()?;
                }
                Key::Added | Key::Replaced if self == Want::Started => {
                    map.next_value::<CheckList<CheckEntry>>()?;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(r)
    }
}

/// Reads `text` as a record, the parts `want` names. None when it is not JSON, or not an object.
pub(super) fn parse_record(text: &str, want: Want) -> Option<Record> {
    let mut d = serde_json::Deserializer::from_str(text);
    let record = want.deserialize(&mut d).ok()?;
    d.end().ok()?;
    Some(record)
}

/// One line of a run's log: the run's place, start and way in, a file added, or a copy kept.
#[derive(Default)]
pub(super) struct LogLine {
    pub(super) seq: Scalar,
    pub(super) when: Scalar,
    pub(super) how: Scalar,
    pub(super) added: Entry,
    pub(super) replaced: Entry,
}

impl<'de> Deserialize<'de> for LogLine {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = LogLine;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a line of a run's log")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<LogLine, A::Error> {
                let mut l = LogLine::default();
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Seq => l.seq = map.next_value()?,
                        Key::When => l.when = map.next_value()?,
                        Key::How => l.how = map.next_value()?,
                        Key::Added => l.added = map.next_value()?,
                        Key::Replaced => l.replaced = map.next_value()?,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(l)
            }
        }
        d.deserialize_map(V)
    }
}

/// Reads one line of a run's log; None for one that does not read, such as a line cut short.
pub(super) fn read_log_line(line: &str) -> Option<LogLine> {
    serde_json::from_str(line).ok()
}

/// A run's record to write, borrowed from the run: the same text, key for key, as the JSON
/// tree earlier versions built, whose keys came out in alphabetical order.
pub(super) struct RecordOut<'a> {
    pub(super) started: i64,
    pub(super) seq: u64,
    pub(super) how: &'a str,
    pub(super) finished: bool,
    pub(super) phone_times: bool,
    pub(super) added: &'a [(BackupRel, u64)],
    pub(super) replaced: &'a [super::history::Replaced],
    pub(super) gone: &'a [BackupRel],
}

impl Serialize for RecordOut<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        /// A list written straight from an iterator.
        struct Each<F>(F);
        impl<I: Iterator<Item: Serialize>, F: Fn() -> I> Serialize for Each<F> {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_seq((self.0)())
            }
        }
        /// A file of `added` or `replaced`; `sum` only for a replaced copy.
        struct File<'a> {
            path: &'a str,
            sum: Option<Option<&'a str>>,
            size: u64,
        }
        impl Serialize for File<'_> {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                let mut m = s.serialize_map(None)?;
                m.serialize_entry("path", self.path)?;
                if let Some(sum) = self.sum {
                    m.serialize_entry("sha256", &sum)?;
                }
                m.serialize_entry("size", &self.size)?;
                m.end()
            }
        }
        let mut m = s.serialize_map(Some(9))?;
        m.serialize_entry(
            "added",
            &Each(|| {
                self.added.iter().map(|(p, size)| File {
                    path: p.as_str(),
                    sum: None,
                    size: *size,
                })
            }),
        )?;
        m.serialize_entry("finished", &self.finished)?;
        m.serialize_entry("gone", &Each(|| self.gone.iter().map(BackupRel::as_str)))?;
        m.serialize_entry("how", self.how)?;
        m.serialize_entry("phone_times", &self.phone_times)?;
        m.serialize_entry(
            "replaced",
            &Each(|| {
                self.replaced.iter().map(|r| File {
                    path: r.path.as_str(),
                    sum: Some(r.sum.as_deref()),
                    size: r.size,
                })
            }),
        )?;
        m.serialize_entry("seq", &self.seq)?;
        m.serialize_entry("started", &self.started)?;
        m.serialize_entry("version", &1)?;
        m.end()
    }
}
