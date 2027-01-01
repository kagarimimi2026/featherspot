//! Private per-app file-backed credential store on Android.
//!
//! Android isolates each app's internal `filesDir` by Linux UID and SELinux policy, so
//! storing secrets inside `$FEATHERSPOT_HOME/config/secrets/` with mode `0600` keeps them
//! private to `featherspot` across launches.

use std::any::Any;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use keyring_core::api::{CredentialApi, CredentialPersistence, CredentialStoreApi};
use keyring_core::{Credential, CredentialStore, Entry, Error, Result};

pub const MODIFIERS: &[(&str, &str)] = &[];

pub const MAX_SECRET_BYTES: usize = 2560;

fn secrets_dir() -> PathBuf {
    let base = std::env::var_os("FEATHERSPOT_HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from("/data/user/0/io.github.kagarimimi2026.featherspot/files")
        });
    base.join("config").join("secrets")
}

fn sanitize(part: &str) -> String {
    part.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                b as char
            } else {
                '_'
            }
        })
        .collect()
}

struct AndroidFileStore {
    dir: PathBuf,
    lock: Arc<Mutex<()>>,
}

struct AndroidFileCredential {
    dir: PathBuf,
    lock: Arc<Mutex<()>>,
    service: String,
    user: String,
}

impl AndroidFileCredential {
    fn path(&self) -> PathBuf {
        self.dir.join(format!(
            "{}__{}.bin",
            sanitize(&self.service),
            sanitize(&self.user)
        ))
    }
}

impl CredentialApi for AndroidFileCredential {
    fn set_secret(&self, secret: &[u8]) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(&self.dir)
            .map_err(|e| Error::PlatformFailure(Box::new(e)))?;
        let path = self.path();
        let tmp = path.with_extension("tmp");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| Error::PlatformFailure(Box::new(e)))?;
        file.write_all(secret)
            .and_then(|()| file.sync_all())
            .map_err(|e| Error::PlatformFailure(Box::new(e)))?;
        drop(file);
        fs::rename(&tmp, &path).map_err(|e| Error::PlatformFailure(Box::new(e)))?;
        Ok(())
    }

    fn get_secret(&self) -> Result<Vec<u8>> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        match fs::read(self.path()) {
            Ok(bytes) => Ok(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::NoEntry),
            Err(e) => Err(Error::PlatformFailure(Box::new(e))),
        }
    }

    fn delete_credential(&self) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        match fs::remove_file(self.path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::NoEntry),
            Err(e) => Err(Error::PlatformFailure(Box::new(e))),
        }
    }

    fn get_credential(&self) -> Result<Option<Arc<Credential>>> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.path().is_file() {
            Ok(Some(Arc::new(AndroidFileCredential {
                dir: self.dir.clone(),
                lock: self.lock.clone(),
                service: self.service.clone(),
                user: self.user.clone(),
            })))
        } else {
            Err(Error::NoEntry)
        }
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        Some((self.service.clone(), self.user.clone()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CredentialStoreApi for AndroidFileStore {
    fn vendor(&self) -> String {
        "featherspot-android-files".to_owned()
    }

    fn id(&self) -> String {
        "android-files-v1".to_owned()
    }

    fn build(
        &self,
        service: &str,
        user: &str,
        _modifiers: Option<&HashMap<&str, &str>>,
    ) -> Result<Entry> {
        let cred = Arc::new(AndroidFileCredential {
            dir: self.dir.clone(),
            lock: self.lock.clone(),
            service: service.to_owned(),
            user: user.to_owned(),
        });
        Ok(Entry::new_with_credential(cred))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn persistence(&self) -> CredentialPersistence {
        CredentialPersistence::UntilDelete
    }
}

fn opened() -> &'static Arc<AndroidFileStore> {
    static STORE: OnceLock<Arc<AndroidFileStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        let dir = secrets_dir();
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        let _ = builder.create(&dir);
        Arc::new(AndroidFileStore {
            dir,
            lock: Arc::new(Mutex::new(())),
        })
    })
}

pub fn store() -> Result<Arc<CredentialStore>> {
    Ok(opened().clone())
}

pub fn available() -> bool {
    true
}

pub async fn wait_for_service() -> std::result::Result<(), crate::Unsupported> {
    Err(crate::Unsupported(crate::Feature::SecretStorage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_replaces_unsafe_path_characters() {
        assert_eq!(sanitize("io.github.featherspot"), "io.github.featherspot");
        assert_eq!(sanitize("../user/name:1"), ".._user_name_1");
    }

    #[test]
    fn file_store_roundtrips_and_deletes_secrets() {
        let dir = std::env::temp_dir().join(format!(
            "featherspot-android-cred-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = AndroidFileStore {
            dir: dir.clone(),
            lock: Arc::new(Mutex::new(())),
        };
        let entry = store.build("featherspot", "spotify", None).unwrap();
        assert!(matches!(entry.get_secret(), Err(Error::NoEntry)));

        entry.set_secret(b"token-v1").unwrap();
        assert_eq!(entry.get_secret().unwrap(), b"token-v1");

        entry.set_secret(b"token-v2").unwrap();
        assert_eq!(entry.get_secret().unwrap(), b"token-v2");

        entry.delete_credential().unwrap();
        assert!(matches!(entry.get_secret(), Err(Error::NoEntry)));
        let _ = fs::remove_dir_all(&dir);
    }
}
