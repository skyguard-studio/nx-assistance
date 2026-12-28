//! The technician's key: what says to the server who they are. Windows keeps it
//! encrypted for this user of this PC (DPAPI), and the page never gets it back.

use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use tracing::warn;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::{PCWSTR, Result};

/// Those of the server have 43 characters.
const MAX_KEY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyProblem {
    /// It cannot be one.
    Invalid,
    NotSaved,
}

/// Where the key is. Without a folder there is never one.
#[derive(Clone)]
pub struct KeyFile(Option<PathBuf>);

impl KeyFile {
    pub fn in_folder(folder: Option<PathBuf>) -> Self {
        Self(folder.map(|folder| folder.join("clave.bin")))
    }

    /// `None` as well if the file cannot be read or is of another user: then the
    /// technician writes it again.
    pub fn load(&self) -> Option<String> {
        let file = fs::read(self.0.as_ref()?).ok()?;
        let key = unprotect(&file)
            .ok()
            .and_then(|key| String::from_utf8(key).ok());
        let key = key.filter(|key| is_key(key));
        if key.is_none() {
            warn!("the key of this PC cannot be read");
        }
        key
    }

    pub fn save(&self, key: &str) -> std::result::Result<(), KeyProblem> {
        let key = key.trim();
        if !is_key(key) {
            return Err(KeyProblem::Invalid);
        }
        self.write(key).map_err(|error| {
            warn!(%error, "the key could not be saved");
            KeyProblem::NotSaved
        })
    }

    fn write(&self, key: &str) -> std::io::Result<()> {
        let path = self.0.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        // The one before stays if this is cut short.
        let new = path.with_extension("new");
        fs::write(&new, protect(key.as_bytes())?)?;
        fs::rename(&new, path)
    }
}

fn is_key(key: &str) -> bool {
    (1..=MAX_KEY).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
}

fn protect(plain: &[u8]) -> Result<Vec<u8>> {
    let (plain, mut sealed) = (blob(plain), CRYPT_INTEGER_BLOB::default());
    // SAFETY: `plain` is only read, and lives until it returns. Windows allocates
    // what it writes, which `take` frees.
    unsafe {
        CryptProtectData(
            &plain,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut sealed,
        )?;
        Ok(take(sealed))
    }
}

fn unprotect(sealed: &[u8]) -> Result<Vec<u8>> {
    let (sealed, mut plain) = (blob(sealed), CRYPT_INTEGER_BLOB::default());
    // SAFETY: see `protect`.
    unsafe {
        CryptUnprotectData(
            &sealed,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut plain,
        )?;
        Ok(take(plain))
    }
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        // Windows does not write there, whatever its type says.
        pbData: bytes.as_ptr().cast_mut(),
    }
}

/// Copies what Windows gave, and wipes and frees it.
///
/// # Safety
///
/// `blob` must be what `CryptProtectData` or `CryptUnprotectData` has just given.
unsafe fn take(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if blob.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: Windows gave these bytes, and nobody else has them.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(blob.pbData, blob.cbData as usize);
        let copy = bytes.to_vec();
        bytes.fill(0);
        LocalFree(Some(HLOCAL(blob.pbData.cast())));
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_back_and_the_file_does_not_have_it() {
        let folder = std::env::temp_dir().join(format!("nx-key-test-{}", std::process::id()));
        let file = KeyFile::in_folder(Some(folder.clone()));
        assert_eq!(file.load(), None);

        file.save("  token-de-prueba-1234\r\n").unwrap();
        assert_eq!(file.load().as_deref(), Some("token-de-prueba-1234"));
        let bytes = fs::read(folder.join("clave.bin")).unwrap();
        assert!(!bytes.windows(8).any(|part| part == b"token-de"));

        for wrong in ["", "   ", "dos palabras", "ñandú", &"x".repeat(MAX_KEY + 1)] {
            assert_eq!(file.save(wrong), Err(KeyProblem::Invalid), "{wrong:?}");
        }
        assert_eq!(file.load().as_deref(), Some("token-de-prueba-1234"));

        for broken in [&bytes[..bytes.len() - 5], b"anything", b""] {
            fs::write(folder.join("clave.bin"), broken).unwrap();
            assert_eq!(file.load(), None);
        }
        file.save("otra").unwrap();
        assert_eq!(file.load().as_deref(), Some("otra"));
        fs::remove_dir_all(folder).unwrap();
        assert_eq!(
            KeyFile::in_folder(None).save("x"),
            Err(KeyProblem::NotSaved)
        );
    }
}
