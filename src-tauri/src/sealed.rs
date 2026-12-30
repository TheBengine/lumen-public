//! Encryption of the preview pictures Lumen keeps on disk (thumbnails and video hover strips):
//! AES-256-GCM from Windows itself, with a random key per cache folder. The key lies next to the
//! pictures, protected by Windows (DPAPI) for the signed-in user, so the files can't be read by
//! another account, from a copied folder or on another PC. No Tauri dependency.

use std::fs;
use std::io;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    BCryptDecrypt, BCryptDestroyKey, BCryptEncrypt, BCryptGenRandom, BCryptGenerateSymmetricKey, CryptProtectData, CryptUnprotectData,
    BCRYPT_AES_GCM_ALG_HANDLE, BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO, BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION, BCRYPT_FLAGS,
    BCRYPT_KEY_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// Extension of an encrypted picture.
pub const EXT: &str = "sealed";
/// The protected key, in the folder of the pictures it opens.
pub const KEY_FILE: &str = "pictures.key";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// The key of one cache folder.
pub struct Key([u8; KEY_LEN]);

/// A CNG key object, freed when dropped. Made for each picture: it takes microseconds, and the
/// workers then never share one.
struct CngKey(BCRYPT_KEY_HANDLE);

impl Drop for CngKey {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyKey(self.0);
        }
    }
}

fn random(buf: &mut [u8]) -> io::Result<()> {
    unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().map_err(io::Error::other)
}

/// Runs `CryptProtectData` or its reverse on `data`.
fn dpapi(data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if protect {
            CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
        .map_err(io::Error::other)?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Ok(bytes)
    }
}

impl Key {
    /// The key of the cache folder `dir`, made on first use. When the stored one can't be opened
    /// (another user's, or damaged), a new one takes its place and the pictures it closed, which
    /// nothing can read any more, are removed.
    pub fn of_folder(dir: &Path) -> io::Result<Key> {
        let file = dir.join(KEY_FILE);
        match fs::read(&file) {
            Ok(stored) => match dpapi(&stored, false).map(<[u8; KEY_LEN]>::try_from) {
                Ok(Ok(key)) => return Ok(Key(key)),
                Ok(Err(_)) => eprintln!("lumen: {} is damaged; making a new key", file.display()),
                Err(e) => eprintln!("lumen: {} can't be opened ({e}); making a new key", file.display()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // Perhaps only for now: the key may still be good, so it is not replaced.
            Err(e) => return Err(e),
        }
        for old in fs::read_dir(dir)?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == EXT)) {
            if let Err(e) = fs::remove_file(&old) {
                eprintln!("lumen: could not remove {}: {e}", old.display());
            }
        }
        let mut key = [0; KEY_LEN];
        random(&mut key)?;
        let part = dir.join(format!("{KEY_FILE}.tmp"));
        fs::write(&part, dpapi(&key, true)?)?;
        fs::rename(&part, &file)?;
        Ok(Key(key))
    }

    fn cng(&self) -> io::Result<CngKey> {
        let mut handle = BCRYPT_KEY_HANDLE::default();
        unsafe { BCryptGenerateSymmetricKey(BCRYPT_AES_GCM_ALG_HANDLE, &mut handle, None, &self.0, 0) }.ok().map_err(io::Error::other)?;
        Ok(CngKey(handle))
    }

    /// `plain` encrypted: nonce, tag, then the picture.
    pub fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        let (mut nonce, mut tag) = ([0; NONCE_LEN], [0; TAG_LEN]);
        random(&mut nonce)?;
        let mut out = vec![0; NONCE_LEN + TAG_LEN + plain.len()];
        let key = self.cng()?;
        let info = mode_info(&mut nonce, &mut tag);
        let mut written = 0;
        unsafe {
            BCryptEncrypt(key.0, Some(plain), Some(&info as *const _ as *const _), None, Some(&mut out[NONCE_LEN + TAG_LEN..]), &mut written, BCRYPT_FLAGS(0))
        }
        .ok()
        .map_err(io::Error::other)?;
        out[..NONCE_LEN].copy_from_slice(&nonce);
        out[NONCE_LEN..NONCE_LEN + TAG_LEN].copy_from_slice(&tag);
        Ok(out)
    }

    /// The picture in `sealed`; an error when it was made with another key or changed since.
    pub fn open(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
        if sealed.len() < NONCE_LEN + TAG_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too short to be an encrypted picture"));
        }
        let (head, body) = sealed.split_at(NONCE_LEN + TAG_LEN);
        let (mut nonce, mut tag) = ([0; NONCE_LEN], [0; TAG_LEN]);
        nonce.copy_from_slice(&head[..NONCE_LEN]);
        tag.copy_from_slice(&head[NONCE_LEN..]);
        let mut out = vec![0; body.len()];
        let key = self.cng()?;
        let info = mode_info(&mut nonce, &mut tag);
        let mut written = 0;
        unsafe { BCryptDecrypt(key.0, Some(body), Some(&info as *const _ as *const _), None, Some(&mut out), &mut written, BCRYPT_FLAGS(0)) }
            .ok()
            .map_err(io::Error::other)?;
        Ok(out)
    }
}

/// What GCM needs beside the key. The pointers are to the caller's arrays, which must outlive it.
fn mode_info(nonce: &mut [u8; NONCE_LEN], tag: &mut [u8; TAG_LEN]) -> BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce.as_mut_ptr(),
        cbNonce: NONCE_LEN as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: TAG_LEN as u32,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_comes_back_as_it_was_and_is_not_readable_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let key = Key::of_folder(dir.path()).unwrap();
        let plain: Vec<u8> = [0xFF, 0xD8, 0xFF, 0xE0].into_iter().chain((0..50_000u32).map(|i| (i % 7) as u8)).collect();
        let sealed = key.seal(&plain).unwrap();
        assert!(!sealed.windows(4).any(|w| w == &plain[..4]) && !sealed.windows(14).any(|w| w == &plain[100..114]));
        assert_ne!(key.seal(&plain).unwrap(), sealed, "every picture has a nonce of its own");
        assert_eq!(key.open(&sealed).unwrap(), plain);
        // The next start reads the same key back; the stored one is not the key itself.
        assert_eq!(Key::of_folder(dir.path()).unwrap().open(&sealed).unwrap(), plain);
        let stored = fs::read(dir.path().join(KEY_FILE)).unwrap();
        assert!(!stored.windows(KEY_LEN).any(|w| w == key.0));
    }

    #[test]
    fn changed_or_foreign_pictures_are_refused() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = Key::of_folder(a.path()).unwrap();
        let mut sealed = key.seal(b"picture").unwrap();
        assert!(Key::of_folder(b.path()).unwrap().open(&sealed).is_err());
        *sealed.last_mut().unwrap() ^= 1;
        assert!(key.open(&sealed).is_err());
        assert!(key.open(b"short").is_err());
    }

    #[test]
    fn a_key_that_cannot_be_opened_is_replaced_and_its_pictures_go() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(KEY_FILE), b"not a key").unwrap();
        fs::write(dir.path().join("a.sealed"), b"lost").unwrap();
        fs::write(dir.path().join("b.none"), b"").unwrap();
        let key = Key::of_folder(dir.path()).unwrap();
        assert!(!dir.path().join("a.sealed").exists() && dir.path().join("b.none").exists());
        let sealed = key.seal(b"x").unwrap();
        assert_eq!(Key::of_folder(dir.path()).unwrap().open(&sealed).unwrap(), b"x");
    }
}
