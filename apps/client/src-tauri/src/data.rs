//! The folder that WebView2 needs for its files. Nothing of ours goes there:
//! the pages use private browsing.

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io, process, thread};

use tracing::warn;

/// For the processes of WebView2 to let go of their files once the windows are
/// closed.
const DELETE_WITHIN: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(100);

pub struct DataFolder {
    /// With one folder for each time that the program is opened.
    all: PathBuf,
    own: PathBuf,
}

impl DataFolder {
    /// Only for the first copy of the program: it deletes what others left if
    /// they ended badly.
    pub fn create() -> io::Result<Self> {
        Self::create_in(env::temp_dir().join("nx-assistance"))
    }

    fn create_in(all: PathBuf) -> io::Result<Self> {
        if let Err(error) = delete(&all) {
            warn!(%error, "files of another time are still there");
        }
        let own = all.join(process::id().to_string());
        fs::create_dir_all(&own)?;
        Ok(Self { all, own })
    }

    pub fn path(&self) -> &Path {
        &self.own
    }

    /// If something still uses it, the next time will delete it.
    pub fn delete(self) {
        let attempts = DELETE_WITHIN.as_millis() / PAUSE.as_millis();
        for _ in 0..attempts {
            if delete(&self.all).is_ok() {
                return;
            }
            thread::sleep(PAUSE);
        }
        warn!("the files of WebView2 are still there");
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
        fs::create_dir_all(all.join("1/EBWebView")).unwrap();
        fs::write(all.join("1/EBWebView/left"), "behind").unwrap();

        let folder = DataFolder::create_in(all.clone()).unwrap();
        assert!(!all.join("1").exists());
        assert!(folder.path().is_dir() && folder.path().starts_with(&all));
        fs::write(folder.path().join("file"), "").unwrap();
        folder.delete();
        assert!(!all.exists());
    }
}
