//! Updates: a signed description of the latest release, and putting its .exe
//! in place of the running one.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::Error;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// The .exe in every release. "windows" stays in the name: versions up to
/// v0.4.6 look for it to offer their Download button.
const EXE: &str = "Boardroom-windows-x64.exe";
/// Raw Ed25519 key. The release workflow signs `update.json` with the private half.
const PUBLIC_KEY: &[u8] = include_bytes!("../assets/update-key.pub");
const MAX_EXE: u64 = 128 * 1024 * 1024;

/// `update.json` in a release: the .exe it describes.
#[derive(Deserialize)]
struct Manifest {
    version: String,
    size: u64,
    sha256: String,
}

type Version = (u64, u64, u64);

/// A newer release whose description carried a valid signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    version: Version,
    pub size: u64,
    sha256: String,
}

impl Release {
    /// `v1.2.3`
    pub fn tag(&self) -> String {
        let (major, minor, patch) = self.version;
        format!("v{major}.{minor}.{patch}")
    }

    pub fn page_url(&self) -> String {
        format!("{REPOSITORY}/releases/tag/{}", self.tag())
    }

    fn exe_url(&self) -> String {
        format!("{REPOSITORY}/releases/download/{}/{EXE}", self.tag())
    }
}

/// `1.2.3` -> (1, 2, 3).
fn parse_version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// The release in `manifest` if it is newer than `current`; an error unless
/// `signature` is the one `key` made for it.
fn newer_release(manifest: &[u8], signature: &[u8], key: &[u8], current: &str) -> Result<Option<Release>, Error> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(manifest, signature)
        .map_err(|_| Error::new("The update isn't signed by Boardroom's release key, so it was refused."))?;
    let unexpected = || Error::new("The update's description can't be read.");
    let manifest: Manifest = serde_json::from_slice(manifest).map_err(|_| unexpected())?;
    let version = parse_version(&manifest.version).ok_or_else(unexpected)?;
    if manifest.size == 0 || manifest.size > MAX_EXE {
        return Err(unexpected());
    }
    let newer = parse_version(current).is_some_and(|current| version > current);
    Ok(newer.then_some(Release { version, size: manifest.size, sha256: manifest.sha256 }))
}

fn get(url: &str) -> Result<impl Read + use<>, Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into();
    let response = agent
        .get(url)
        .header("User-Agent", concat!("boardroom/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| Error::new(format!("Couldn't reach the update on GitHub ({e}).")))?;
    Ok(response.into_body().into_reader())
}

/// Ask GitHub for the latest release (blocking; run off the UI thread).
pub fn check() -> Result<Option<Release>, Error> {
    let fetch = |name: &str| {
        let mut bytes = Vec::new();
        get(&format!("{REPOSITORY}/releases/latest/download/{name}"))?
            .take(64 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| Error::new(format!("Couldn't check for updates ({e}).")))?;
        Ok(bytes)
    };
    newer_release(&fetch("update.json")?, &fetch("update.json.sig")?, PUBLIC_KEY, CURRENT_VERSION)
}

/// The release's .exe, checked against its signed description (blocking).
/// `done` counts the bytes received; `progress` is called after each part.
pub fn download(release: &Release, done: &AtomicU64, progress: impl Fn()) -> Result<Vec<u8>, Error> {
    receive(release, get(&release.exe_url())?, done, progress)
}

fn receive(release: &Release, from: impl Read, done: &AtomicU64, progress: impl Fn()) -> Result<Vec<u8>, Error> {
    // One byte more than expected is enough to notice a file that is too long.
    let mut from = from.take(release.size + 1);
    let mut exe = Vec::with_capacity(release.size as usize + 1);
    loop {
        let read = (&mut from)
            .take(256 * 1024)
            .read_to_end(&mut exe)
            .map_err(|e| Error::new(format!("The download stopped ({e}). Try again.")))?;
        if read == 0 {
            break;
        }
        done.store(exe.len() as u64, Ordering::Relaxed);
        progress();
    }
    let sha256: String = Sha256::digest(&exe).iter().map(|b| format!("{b:02x}")).collect();
    if exe.len() as u64 != release.size || sha256 != release.sha256 {
        return Err(Error::new("The downloaded file is incomplete or damaged, so it was refused. Try again."));
    }
    Ok(exe)
}

fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Put `new_exe` in place of the running `exe`. Windows can't overwrite a
/// running .exe but can rename it, so the old one stays as `.old` until
/// `clean_up`. After an error the old one is still in place.
pub fn install(new_exe: &[u8], exe: &Path) -> Result<(), Error> {
    install_with(new_exe, exe, |from, to| fs::rename(from, to))
}

fn install_with(new_exe: &[u8], exe: &Path, rename: impl Fn(&Path, &Path) -> io::Result<()>) -> Result<(), Error> {
    let (old, new) = (beside(exe, ".old"), beside(exe, ".new"));
    let failed = |e: io::Error| {
        let _ = fs::remove_file(&new);
        Error::new(format!("Couldn't replace {} ({e}). Download the new version from its page instead.", exe.display()))
    };
    let _ = fs::remove_file(&old);
    File::create(&new).and_then(|mut f| f.write_all(new_exe).and_then(|()| f.sync_all())).map_err(failed)?;
    rename(exe, &old).map_err(failed)?;
    rename(&new, exe).map_err(|e| match rename(&old, exe) {
        Ok(()) => failed(e),
        Err(_) => Error::new(format!("The update stopped halfway ({e}). The old version is now {}.", old.display())),
    })
}

/// Remove what an update left behind. Called once the window is up, so the old
/// version is still there if the new one can't open. The old one may be
/// closing just then; the next start tries again.
pub fn clean_up(exe: &Path) {
    for suffix in [".old", ".new"] {
        let _ = fs::remove_file(beside(exe, suffix));
    }
}

#[cfg(test)]
mod tests {
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    const EXE_BYTES: &[u8] = b"new version";

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn manifest(version: &str) -> Vec<u8> {
        format!(r#"{{"version":"{version}","size":{},"sha256":"{}"}}"#, EXE_BYTES.len(), sha256(EXE_BYTES)).into_bytes()
    }

    fn offered(version: &str, current: &str) -> Result<Option<Release>, Error> {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let manifest = manifest(version);
        newer_release(&manifest, key.sign(&manifest).as_ref(), key.public_key().as_ref(), current)
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("boardroom-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn only_a_newer_version_is_offered() {
        let release = offered("0.10.0", "0.9.9").unwrap().unwrap();
        assert_eq!(release.tag(), "v0.10.0");
        assert_eq!(release.page_url(), "https://github.com/gvoze32/boardroom/releases/tag/v0.10.0");
        assert_eq!(
            release.exe_url(),
            "https://github.com/gvoze32/boardroom/releases/download/v0.10.0/Boardroom-windows-x64.exe"
        );
        assert_eq!(offered("0.9.9", "0.9.9"), Ok(None));
        assert_eq!(offered("0.9.8", "0.9.9"), Ok(None));
        assert!(offered("0.10", "0.9.9").is_err());
        assert!(offered("0.10.0/../../x", "0.9.9").is_err());
    }

    #[test]
    fn a_changed_or_foreign_description_is_refused() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let signature = key.sign(&manifest("9.0.0"));
        let public = key.public_key().as_ref();
        assert!(newer_release(&manifest("9.0.0"), signature.as_ref(), public, "0.5.0").is_ok());
        assert!(newer_release(&manifest("9.0.1"), signature.as_ref(), public, "0.5.0").is_err());
        assert!(newer_release(&manifest("9.0.0"), b"", public, "0.5.0").is_err());
        assert!(newer_release(&manifest("9.0.0"), signature.as_ref(), PUBLIC_KEY, "0.5.0").is_err());
    }

    #[test]
    fn a_download_must_match_its_description() {
        let release = offered("9.0.0", "0.5.0").unwrap().unwrap();
        let done = AtomicU64::new(0);
        let receive = |bytes: &[u8]| receive(&release, bytes, &done, || ());
        assert_eq!(receive(EXE_BYTES).as_deref(), Ok(EXE_BYTES));
        assert_eq!(done.load(Ordering::Relaxed), release.size);
        assert!(receive(b"new versioX").is_err(), "damaged");
        assert!(receive(b"new").is_err(), "too short");
        assert!(receive(b"new version and more").is_err(), "too long");
    }

    #[test]
    fn the_new_exe_takes_the_old_ones_place() {
        let folder = folder("install");
        let exe = folder.join("My Boardroom.exe");
        fs::write(&exe, b"old version").unwrap();
        install(EXE_BYTES, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), EXE_BYTES);
        assert_eq!(fs::read(folder.join("My Boardroom.exe.old")).unwrap(), b"old version");
        clean_up(&exe);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_failed_install_keeps_the_old_exe() {
        let folder = folder("rollback");
        let exe = folder.join("Boardroom.exe");
        fs::write(&exe, b"old version").unwrap();
        for failing in [1, 2] {
            let calls = std::cell::Cell::new(0);
            let result = install_with(EXE_BYTES, &exe, |from, to| {
                calls.set(calls.get() + 1);
                if calls.get() == failing { Err(io::ErrorKind::PermissionDenied.into()) } else { fs::rename(from, to) }
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&exe).unwrap(), b"old version");
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "nothing left behind");
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_release_key_is_an_ed25519_key() {
        assert_eq!(PUBLIC_KEY.len(), 32);
    }
}
