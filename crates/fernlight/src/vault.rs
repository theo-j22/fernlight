//! Secrets, encrypted with a key that only the current Windows user has.

use std::marker::PhantomData;
use std::path::PathBuf;

use fernlight_core::storage::{SharedVault, Vault, log};
use fernlight_core::{Error, Result};
use serde::{Serialize, de::DeserializeOwned};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

struct FileVault<T> {
    path: PathBuf,
    holds: PhantomData<fn() -> T>,
}

/// Stores something encrypted in this file.
pub fn vault<T: Serialize + DeserializeOwned + Clone + Send + 'static>(path: PathBuf) -> SharedVault<T> {
    std::sync::Arc::new(FileVault { path, holds: PhantomData })
}

impl<T: Serialize + DeserializeOwned> Vault<T> for FileVault<T> {
    fn load(&self) -> Option<T> {
        let stored = std::fs::read(&self.path).ok()?;
        // Copied from another PC or damaged. The user signs in again.
        let read = protect(&stored, false).and_then(|plain| serde_json::from_slice(&plain).map_err(|e| Error::new(e.to_string())));
        read.map_err(log).ok()
    }

    fn save(&self, value: Option<&T>) -> Result<()> {
        let Some(value) = value else {
            return match std::fs::remove_file(&self.path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            };
        };
        let plain = serde_json::to_vec(value).map_err(|e| Error::new(e.to_string()))?;
        let fresh = self.path.with_extension("bin.tmp");
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&fresh, protect(&plain, true)?)?;
        Ok(std::fs::rename(fresh, &self.path)?)
    }
}

fn protect(bytes: &[u8], hide: bool) -> Result<Vec<u8>> {
    let given = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr().cast_mut() };
    let mut made = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Windows only reads what it is given, and what it makes is copied before it is freed.
    unsafe {
        if hide {
            CryptProtectData(&given, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut made)
        } else {
            CryptUnprotectData(&given, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut made)
        }
        .map_err(|e| Error::new(e.message()))?;
        let copy = std::slice::from_raw_parts(made.pbData, made.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(made.pbData.cast())));
        Ok(copy)
    }
}
