//! The folder that WebView2 needs for its files. Nothing of ours goes there:
//! the pages use private browsing.

use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io, process, thread};

use tracing::warn;
use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

/// For the processes of WebView2 to let go of their files once the windows are
/// closed.
const DELETE_WITHIN: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(100);

/// The one of this copy of the program. Others may be open at the same time,
/// each with its own.
pub struct DataFolder {
    /// With one folder for each copy.
    all: PathBuf,
    own: PathBuf,
    /// Beside the folder, for as long as it is in use: Windows deletes it when
    /// the process ends, however it ends.
    in_use: File,
}

impl DataFolder {
    /// Deletes what other copies left, if they ended badly. `name` is that of the
    /// application.
    pub fn create(name: &str) -> io::Result<Self> {
        Self::create_in(env::temp_dir().join(name), &process::id().to_string())
    }

    fn create_in(all: PathBuf, name: &str) -> io::Result<Self> {
        fs::create_dir_all(&all)?;
        let own = all.join(name);
        // Before the folder, so that no other copy ever sees it without this.
        let in_use = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(mark_of(&own))?;
        delete_left_behind(&all, &own);
        fs::create_dir_all(&own)?;
        Ok(Self { all, own, in_use })
    }

    pub fn path(&self) -> &Path {
        &self.own
    }

    /// If something still uses it, the next time will delete it.
    pub fn delete(self) {
        let attempts = DELETE_WITHIN.as_millis() / PAUSE.as_millis();
        let deleted = (0..attempts).any(|_| {
            let deleted = delete(&self.own).is_ok();
            if !deleted {
                thread::sleep(PAUSE);
            }
            deleted
        });
        if !deleted {
            warn!("the files of WebView2 are still there");
        }
        drop(self.in_use);
        // Only if it is empty: another copy may be using it.
        let _ = fs::remove_dir(&self.all);
    }
}

fn mark_of(folder: &Path) -> PathBuf {
    folder.with_extension("in-use")
}

fn delete_left_behind(all: &Path, own: &Path) {
    let Ok(entries) = fs::read_dir(all) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        // The one of this process is of another that had the same number.
        let is_used = path != own && mark_of(&path).exists();
        if path.is_dir()
            && !is_used
            && let Err(error) = delete(&path)
        {
            warn!(%error, "files of another time are still there");
        }
    }
}

fn delete(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_left_of_this_time_nor_of_the_one_before() {
        let all = env::temp_dir().join(format!("nx-assistance-test-{}", process::id()));
        for left in ["1", "2"] {
            fs::create_dir_all(all.join(left).join("EBWebView")).unwrap();
            fs::write(all.join(left).join("EBWebView/left"), "behind").unwrap();
        }

        let first = DataFolder::create_in(all.clone(), "2").unwrap();
        assert!(!all.join("1").exists());
        assert!(first.path().is_dir() && first.path().starts_with(&all));
        assert_eq!(fs::read_dir(first.path()).unwrap().count(), 0);
        fs::write(first.path().join("file"), "").unwrap();

        // Another copy, at the same time.
        let second = DataFolder::create_in(all.clone(), "3").unwrap();
        assert!(first.path().join("file").exists());
        second.delete();
        assert!(first.path().join("file").exists());
        first.delete();
        assert!(!all.exists());
    }
}
