//! Where the iPhone's Apple backup is written: every file the iPhone sends, moves or removes
//! goes through `src/disk`, inside the backup's `apple` folder only. Each file is written under
//! a staging name and put in place once the iPhone says it is whole, so a cut cable never leaves
//! half a file under a name Apple's list trusts.

use crate::disk::{Staged, copy_whole, delete, free_space, rename_patiently};
use idevice::IdeviceError;
use idevice::mobilebackup2::{BackupDelegate, BackupProgress, DirEntryInfo};
use std::fs;
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The file being received, staged until the iPhone says it is whole.
type Current = Arc<Mutex<Option<Staged>>>;

/// The `apple` folder of one backup, as the iPhone's backup sees it.
pub(crate) struct Sink {
    root: PathBuf,
    current: Current,
    /// The last progress the iPhone gave, read by the job between its steps.
    progress: Arc<Mutex<BackupProgress>>,
    /// Why a file could not be put in place, the first time one could not.
    failed: Mutex<Option<String>>,
}

fn refused(why: impl Into<String>) -> IdeviceError {
    IdeviceError::InternalError(why.into())
}

fn io_error(e: &io::Error) -> IdeviceError {
    refused(e.to_string())
}

impl Sink {
    pub(crate) fn new(root: &Path) -> Sink {
        Sink {
            root: root.to_path_buf(),
            current: Arc::new(Mutex::new(None)),
            progress: Arc::new(Mutex::new(BackupProgress::default())),
            failed: Mutex::new(None),
        }
    }

    /// The progress, for the job to show while the backup runs.
    pub(crate) fn progress(&self) -> Arc<Mutex<BackupProgress>> {
        Arc::clone(&self.progress)
    }

    /// Why a file the iPhone sent could not be kept, if one could not.
    pub(crate) fn failure(&self) -> Option<String> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `path` when it is inside the `apple` folder, with no part that climbs out of it.
    fn inside<'a>(&self, path: &'a Path) -> Result<&'a Path, IdeviceError> {
        let climbs = path.components().any(|c| c == Component::ParentDir);
        if climbs || !path.starts_with(&self.root) {
            return Err(refused(format!(
                "the iPhone asked for a place outside its backup folder: {}",
                path.display()
            )));
        }
        Ok(path)
    }

    /// Puts the file being received in place.
    fn commit_current(&self) {
        let staged = self
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(staged) = staged
            && let Err(e) = staged.commit()
        {
            let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
            failed.get_or_insert(e.to_string());
        }
    }
}

/// What the iPhone writes into the staged file.
struct Receiving(Current);

impl Write for Receiving {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match current.as_mut() {
            Some(staged) => staged.file()?.write(buf),
            None => Err(io::Error::other("no file is being received")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match current.as_mut() {
            Some(staged) => staged.file()?.flush(),
            None => Ok(()),
        }
    }
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let mut target = to.to_path_buf();
            target.push(entry.file_name());
            copy_tree(&entry.path(), &target)?;
        }
        Ok(())
    } else {
        copy_whole(from, to)
    }
}

impl BackupDelegate for Sink {
    fn get_free_disk_space(&self, path: &Path) -> u64 {
        let existing = path.ancestors().find(|p| p.exists()).unwrap_or(&self.root);
        free_space(existing).unwrap_or(1 << 50)
    }

    fn open_file_read<'a>(
        &'a self,
        path: &'a Path,
    ) -> Boxed<'a, Result<Box<dyn Read + Send>, IdeviceError>> {
        Box::pin(async move {
            let path = self.inside(path)?;
            let file = fs::File::open(path).map_err(|e| io_error(&e))?;
            Ok(Box::new(io::BufReader::new(file)) as Box<dyn Read + Send>)
        })
    }

    fn create_file_write<'a>(
        &'a self,
        path: &'a Path,
    ) -> Boxed<'a, Result<Box<dyn Write + Send>, IdeviceError>> {
        Box::pin(async move {
            let path = self.inside(path)?;
            // A file the iPhone left unfinished is dropped, which removes its staging copy.
            self.current
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| io_error(&e))?;
            }
            let staged = Staged::new(path).map_err(|e| io_error(&e))?;
            *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Some(staged);
            Ok(Box::new(Receiving(Arc::clone(&self.current))) as Box<dyn Write + Send>)
        })
    }

    fn create_dir_all<'a>(&'a self, path: &'a Path) -> Boxed<'a, Result<(), IdeviceError>> {
        Box::pin(async move { fs::create_dir_all(self.inside(path)?).map_err(|e| io_error(&e)) })
    }

    fn remove<'a>(&'a self, path: &'a Path) -> Boxed<'a, Result<(), IdeviceError>> {
        Box::pin(async move {
            let path = self.inside(path)?;
            let done = if path.is_dir() {
                fs::remove_dir_all(path)
            } else {
                delete(path)
            };
            match done {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(io_error(&e)),
                _ => Ok(()),
            }
        })
    }

    fn rename<'a>(&'a self, from: &'a Path, to: &'a Path) -> Boxed<'a, Result<(), IdeviceError>> {
        Box::pin(async move {
            let (from, to) = (self.inside(from)?, self.inside(to)?);
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir).map_err(|e| io_error(&e))?;
            }
            rename_patiently(from, to).map_err(|e| io_error(&e))
        })
    }

    fn copy<'a>(&'a self, src: &'a Path, dst: &'a Path) -> Boxed<'a, Result<(), IdeviceError>> {
        Box::pin(async move {
            copy_tree(self.inside(src)?, self.inside(dst)?).map_err(|e| io_error(&e))
        })
    }

    fn exists<'a>(&'a self, path: &'a Path) -> Boxed<'a, bool> {
        Box::pin(async move { self.inside(path).is_ok_and(Path::exists) })
    }

    fn is_dir<'a>(&'a self, path: &'a Path) -> Boxed<'a, bool> {
        Box::pin(async move { self.inside(path).is_ok_and(Path::is_dir) })
    }

    fn list_dir<'a>(
        &'a self,
        path: &'a Path,
    ) -> Boxed<'a, Result<Vec<DirEntryInfo>, IdeviceError>> {
        Box::pin(async move {
            let entries = fs::read_dir(self.inside(path)?).map_err(|e| io_error(&e))?;
            Ok(entries
                .flatten()
                .filter(|e| !crate::disk::is_staging(&e.file_name().to_string_lossy()))
                .filter_map(|e| {
                    let meta = e.metadata().ok()?;
                    Some(DirEntryInfo {
                        name: e.file_name().to_string_lossy().into_owned(),
                        is_dir: meta.is_dir(),
                        is_file: meta.is_file(),
                        size: meta.len(),
                        modified: meta.modified().ok(),
                    })
                })
                .collect())
        })
    }

    fn on_file_received(&self, _path: &str, _file_count: u32) {
        self.commit_current();
    }

    fn on_progress(&self, progress: BackupProgress) {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = progress;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn a_file_is_in_place_only_once_the_iphone_says_it_is_whole() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::new(dir.path());
        let file = dir.path().join("udid/ab/abcd");

        let mut w = run(sink.create_file_write(&file)).unwrap();
        w.write_all(b"half").unwrap();
        assert!(!file.exists(), "not in place while it is received");
        w.write_all(b" and half").unwrap();
        drop(w);
        sink.on_file_received("udid/ab/abcd", 1);

        assert_eq!(fs::read(&file).unwrap(), b"half and half");
        assert!(sink.failure().is_none());
    }

    #[test]
    fn a_file_the_iphone_never_finished_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::new(dir.path());
        let first = dir.path().join("udid/a");
        let second = dir.path().join("udid/b");

        let mut w = run(sink.create_file_write(&first)).unwrap();
        w.write_all(b"cut off").unwrap();
        let _ = run(sink.create_file_write(&second)).unwrap();
        sink.on_file_received("udid/b", 1);

        assert!(!first.exists());
        let left: Vec<_> = fs::read_dir(dir.path().join("udid")).unwrap().collect();
        assert_eq!(left.len(), 1, "no staging copy is left behind");
    }

    #[test]
    fn places_outside_the_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::new(&dir.path().join("apple"));

        assert!(run(sink.create_file_write(&dir.path().join("elsewhere"))).is_err());
        assert!(run(sink.create_dir_all(&dir.path().join("apple/../x"))).is_err());
        assert!(!run(sink.exists(dir.path())));
    }

    #[test]
    fn moves_copies_and_removes_stay_inside() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::new(dir.path());
        let (a, b, c) = (
            dir.path().join("u/a"),
            dir.path().join("u/sub/b"),
            dir.path().join("u/c"),
        );
        fs::create_dir_all(dir.path().join("u")).unwrap();
        fs::write(&a, "x").unwrap();

        run(sink.rename(&a, &b)).unwrap();
        run(sink.copy(&b, &c)).unwrap();
        run(sink.remove(&dir.path().join("u/sub"))).unwrap();
        run(sink.remove(&dir.path().join("u/never there"))).unwrap();

        assert!(!a.exists() && !b.exists());
        assert_eq!(fs::read(&c).unwrap(), b"x");
        let listed = run(sink.list_dir(&dir.path().join("u"))).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_file);
    }
}
