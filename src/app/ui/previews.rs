//! The picker's previews made side by side: which file is next, and how many pixels are held at
//! once.

use super::thumbs::MAX_PREVIEW_PIXELS;
use crate::*;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The files whose previews are wanted, handed out one by one.
#[derive(Default)]
pub(super) struct Queue {
    wanted: Mutex<Wanted>,
    changed: Condvar,
}

#[derive(Default)]
struct Wanted {
    /// Not begun yet, the next one first.
    todo: VecDeque<PathBuf>,
    /// The files of the newest request already handed out. Its preview may be on its way to the
    /// window as the window asks once more, so such a file is not handed out again until a request
    /// comes without it: then the window has the preview, or shows the file no more.
    given: HashSet<PathBuf>,
    /// Handed out, and its preview not made yet.
    making: HashSet<PathBuf>,
    closed: bool,
}

impl Queue {
    /// Wants `rows` and nothing that was wanted before: rows scrolled past are never decoded.
    pub(super) fn ask(&self, rows: Vec<PathBuf>) {
        let mut wanted = lock(&self.wanted);
        let begun = |p: &PathBuf| wanted.given.contains(p) || wanted.making.contains(p);
        let (given, todo) = rows.into_iter().partition::<Vec<_>, _>(begun);
        wanted.given = given.into_iter().collect();
        wanted.todo = todo.into();
        self.changed.notify_all();
    }

    /// The file to make a preview of now, waiting for one; None once the picker is closed.
    pub(super) fn next(&self) -> Option<PathBuf> {
        let mut wanted = lock(&self.wanted);
        loop {
            if wanted.closed {
                return None;
            }
            if let Some(path) = wanted.todo.pop_front() {
                wanted.given.insert(path.clone());
                wanted.making.insert(path.clone());
                return Some(path);
            }
            wanted = self
                .changed
                .wait(wanted)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The preview of `path` is made, or cannot be.
    pub(super) fn made(&self, path: &Path) {
        lock(&self.wanted).making.remove(path);
    }

    /// Nothing more is wanted.
    pub(super) fn close(&self) {
        lock(&self.wanted).closed = true;
        self.changed.notify_all();
    }
}

/// Room for the pictures opened side by side: `MAX_PREVIEW_PIXELS` at once, as many as one picture
/// alone may have, so several huge photos never have more pixels in memory than one.
#[derive(Default)]
pub(super) struct Room {
    used: Mutex<Used>,
    freed: Condvar,
    /// Held by the one picture being read, until it has its room.
    turn: Mutex<()>,
}

#[derive(Default)]
struct Used {
    pixels: u64,
    closed: bool,
}

/// The turn to read a picture whole. Pictures are read one at a time, as a slow drive likes best,
/// and only one that is read ever waits for room: a huge one is not passed by the small ones after
/// it, and those are not held in memory meanwhile.
pub(super) struct Turn<'a> {
    room: &'a Room,
    _held: MutexGuard<'a, ()>,
}

/// A picture's room, free again when dropped.
pub(super) struct Place<'a> {
    room: &'a Room,
    pixels: u64,
}

impl Room {
    /// Waits for the turn to read a picture; None once the picker is closed.
    pub(super) fn turn(&self) -> Option<Turn<'_>> {
        let held = lock(&self.turn);
        (!lock(&self.used).closed).then_some(Turn {
            room: self,
            _held: held,
        })
    }

    /// The picker is closed: a picture still waiting to be read, or for room, is not opened at all.
    pub(super) fn close(&self) {
        lock(&self.used).closed = true;
        self.freed.notify_all();
    }
}

impl<'a> Turn<'a> {
    /// Waits for room for `pixels`, then lets the next picture be read; None once the picker is
    /// closed.
    pub(super) fn place(self, pixels: u64) -> Option<Place<'a>> {
        let room = self.room;
        let full = |used: &mut Used| !used.closed && used.pixels + pixels > MAX_PREVIEW_PIXELS;
        let mut used = room
            .freed
            .wait_while(lock(&room.used), full)
            .unwrap_or_else(PoisonError::into_inner);
        if used.closed {
            return None;
        }
        used.pixels += pixels;
        Some(Place { room, pixels })
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        lock(&self.room.used).pixels -= self.pixels;
        self.room.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    fn todo(queue: &Queue) -> Vec<PathBuf> {
        lock(&queue.wanted).todo.iter().cloned().collect()
    }

    #[test]
    fn the_newest_request_replaces_what_was_not_begun() {
        let queue = Queue::default();
        queue.ask(paths(&["a", "b", "c"]));
        assert_eq!(queue.next(), Some("a".into()));

        queue.ask(paths(&["x", "c"]));

        assert_eq!(todo(&queue), paths(&["x", "c"]));
    }

    #[test]
    fn a_preview_being_made_or_on_its_way_is_not_made_twice() {
        let queue = Queue::default();
        queue.ask(paths(&["a", "b"]));
        assert_eq!(queue.next(), Some("a".into()));

        queue.ask(paths(&["a", "b", "c"]));
        assert_eq!(todo(&queue), paths(&["b", "c"]), "being made");
        queue.made(Path::new("a"));
        queue.ask(paths(&["a", "c"]));
        assert_eq!(todo(&queue), paths(&["c"]), "on its way to the window");
    }

    #[test]
    fn a_preview_the_window_freed_is_made_again() {
        let queue = Queue::default();
        // Made while in view, then scrolled past.
        queue.ask(paths(&["a"]));
        queue.next();
        queue.made(Path::new("a"));
        queue.ask(paths(&["b"]));
        queue.ask(paths(&["a"]));
        assert_eq!(todo(&queue), paths(&["a"]));

        // Scrolled past before it was made.
        queue.next();
        queue.ask(paths(&["b"]));
        queue.made(Path::new("a"));
        queue.ask(paths(&["a"]));
        assert_eq!(todo(&queue), paths(&["a"]));
    }

    #[test]
    fn a_closed_picker_begins_no_more_previews() {
        let queue = Queue::default();
        queue.ask(paths(&["a", "b"]));

        queue.close();

        assert_eq!(queue.next(), None);
    }

    #[test]
    fn pictures_opened_side_by_side_never_have_more_pixels_than_one_may() {
        let room = Room::default();
        let (now, most) = (AtomicU64::new(0), AtomicU64::new(0));
        let sizes = [1, 12, 50, 30, 100, 2, 48, 64].map(|mp| mp * MAX_PREVIEW_PIXELS / 100);

        thread::scope(|s| {
            for pixels in sizes {
                let (room, now, most) = (&room, &now, &most);
                s.spawn(move || {
                    for _ in 0..200 {
                        let _place = room.turn().unwrap().place(pixels).unwrap();
                        let open = now.fetch_add(pixels, Ordering::SeqCst) + pixels;
                        most.fetch_max(open, Ordering::SeqCst);
                        now.fetch_sub(pixels, Ordering::SeqCst);
                    }
                });
            }
        });

        assert!(most.into_inner() <= MAX_PREVIEW_PIXELS);
        assert_eq!(lock(&room.used).pixels, 0);
    }

    #[test]
    fn a_picture_that_makes_the_decoder_fail_gives_its_room_back() {
        let room = Room::default();

        let broke = crate::jobs::caught(|| {
            let _place = room.turn().unwrap().place(MAX_PREVIEW_PIXELS);
            panic!("decoder broke")
        });

        assert!(broke.is_err());
        assert!(room.turn().unwrap().place(MAX_PREVIEW_PIXELS).is_some());
    }

    #[test]
    fn a_picture_waiting_for_room_gives_up_when_the_picker_closes() {
        let room = Room::default();
        let _all = room.turn().unwrap().place(MAX_PREVIEW_PIXELS);

        let waiting = thread::scope(|s| {
            let waiting = s.spawn(|| room.turn().and_then(|turn| turn.place(1)).is_some());
            room.close();
            waiting.join().unwrap()
        });

        assert!(!waiting);
        assert!(room.turn().is_none(), "and no other picture is read");
    }
}
