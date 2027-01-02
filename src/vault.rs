//! The Vault: every Credential, encrypted with a key derived from the Master Password.
//!
//! File format (`vault.json`): JSON with the Argon2id parameters, a random salt, a random
//! XChaCha20-Poly1305 nonce and the ciphertext of the JSON-encoded credentials. A fresh
//! nonce is drawn on every save. There is no recovery: losing the Master Password loses
//! the Credentials (Projects and Hosts are stored separately and survive).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::Rng;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::model::{CredentialId, new_id, write_atomic};

mod remember;

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop, PartialEq)]
pub struct Credential {
    pub label: String,
    pub secret: Secret,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.secret {
            Secret::Password { .. } => "password",
            Secret::PrivateKey { .. } => "private key",
        };
        write!(f, "Credential({:?}, {kind})", self.label)
    }
}

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Secret {
    Password { password: String },
    /// OpenSSH or PuTTY `.ppk` private key text, with its passphrase if it has one.
    PrivateKey { key: String, passphrase: Option<String> },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
struct KdfParams {
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
}

impl KdfParams {
    #[cfg(not(test))]
    const DEFAULT: Self = Self { memory_kib: 64 * 1024, iterations: 3, parallelism: 1 };
    // Tests use cheap parameters; the format and code path are the same.
    #[cfg(test)]
    const DEFAULT: Self = Self { memory_kib: 1024, iterations: 1, parallelism: 1 };
}

#[derive(Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    kdf: KdfParams,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Contents {
    credentials: BTreeMap<CredentialId, Credential>,
}

impl Contents {
    /// The Credentials as encrypted, measured first: a buffer that grows as it fills leaves each
    /// smaller copy of itself behind in memory, with the secrets in it, and only the last is wiped.
    fn to_plaintext(&self) -> Result<Zeroizing<Vec<u8>>> {
        struct Length(usize);
        impl std::io::Write for Length {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += bytes.len();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut length = Length(0);
        serde_json::to_writer(&mut length, self)?;
        let mut plaintext = Zeroizing::new(Vec::with_capacity(length.0));
        serde_json::to_writer(&mut *plaintext, self)?;
        Ok(plaintext)
    }
}

/// An unlocked Vault. The derived key is wiped from memory when this is dropped (locking).
pub struct Vault {
    path: PathBuf,
    kdf: KdfParams,
    salt: [u8; 16],
    key: Zeroizing<[u8; 32]>,
    contents: Contents,
}

const WRONG_PASSWORD: &str = "Wrong master password.";

impl Vault {
    pub const FILE: &'static str = "vault.json";
    /// What `change_master_password` says when `current` doesn't open the Vault.
    pub const WRONG_CURRENT_PASSWORD: &'static str = "The current master password is wrong.";

    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(Self::FILE)
    }

    pub fn exists(dir: &Path) -> bool {
        Self::path_in(dir).exists()
    }

    /// First run: create an empty Vault protected by `master_password`.
    pub fn create(dir: &Path, master_password: &str) -> Result<Self> {
        if master_password.chars().count() < 8 {
            bail!("The master password needs at least 8 characters.");
        }
        // Another window may have created one since the dialog opened; never overwrite it.
        if Self::exists(dir) {
            bail!("A vault already exists. Unlock it with its master password instead.");
        }
        let mut salt = [0u8; 16];
        rand::rng().fill_bytes(&mut salt);
        let kdf = KdfParams::DEFAULT;
        let key = derive_key(master_password, &salt, kdf)?;
        let path = Self::path_in(dir);
        crate::model::create_private_dir(dir)?;
        // Serialize concurrent first-time creations across windows/processes so a second
        // creation can never overwrite a vault created while Argon2 was running.
        let _turn = take_turn(&path)?;
        if Self::exists(dir) {
            bail!("A vault already exists. Unlock it with its master password instead.");
        }
        let vault = Self { path, kdf, salt, key, contents: Contents::default() };
        vault.write(&vault.contents)?;
        Ok(vault)
    }

    pub fn unlock(dir: &Path, master_password: &str) -> Result<Self> {
        let path = Self::path_in(dir);
        let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let file: VaultFile = serde_json::from_str(&text).context("the vault file is damaged")?;
        if file.version != 1 {
            bail!("unsupported vault version {}", file.version);
        }
        let salt: [u8; 16] = B64
            .decode(&file.salt)?
            .try_into()
            .map_err(|_| anyhow!("the vault file is damaged (salt)"))?;
        let key = derive_key(master_password, &salt, file.kdf)?;
        Self::decrypt(path, file, salt, key)
    }

    fn decrypt(path: PathBuf, file: VaultFile, salt: [u8; 16], key: Zeroizing<[u8; 32]>) -> Result<Self> {
        let nonce = B64.decode(&file.nonce)?;
        let nonce = XNonce::try_from(nonce.as_slice()).map_err(|_| anyhow!("the vault file is damaged (nonce)"))?;
        let ciphertext = B64.decode(&file.ciphertext)?;
        let cipher = XChaCha20Poly1305::new(&(*key).into());
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(&nonce, ciphertext.as_ref())
                .map_err(|_| anyhow!(WRONG_PASSWORD))?,
        );
        let contents: Contents = serde_json::from_slice(&plaintext).context("the vault contents are damaged")?;
        Ok(Self { path, kdf: file.kdf, salt, key, contents })
    }

    /// Encrypt `contents` with a fresh nonce and write them as the Vault file.
    fn write(&self, contents: &Contents) -> Result<()> {
        let mut nonce = [0u8; 24];
        rand::rng().fill_bytes(&mut nonce);
        let plaintext = contents.to_plaintext()?;
        let cipher = XChaCha20Poly1305::new(&(*self.key).into());
        let ciphertext = cipher
            .encrypt(&XNonce::from(nonce), plaintext.as_ref())
            .map_err(|_| anyhow!("encryption failed"))?;
        let file = VaultFile {
            version: 1,
            kdf: self.kdf,
            salt: B64.encode(self.salt),
            nonce: B64.encode(nonce),
            ciphertext: B64.encode(ciphertext),
        };
        write_atomic(&self.path, serde_json::to_string_pretty(&file)?.as_bytes())
    }

    /// The Credentials as saved now, which another Komando process (a second window, or the
    /// elevated shell window) may have changed since this one unlocked.
    fn latest(&self) -> Result<Contents> {
        let text = fs::read_to_string(&self.path).with_context(|| format!("reading {}", self.path.display()))?;
        let file: VaultFile = serde_json::from_str(&text).context("the vault file is damaged")?;
        let changed = || anyhow!("The master password was changed in another Komando window. Lock the vault and unlock it again.");
        if file.version != 1 || file.kdf != self.kdf || B64.decode(&file.salt)? != self.salt {
            return Err(changed());
        }
        let vault = Self::decrypt(self.path.clone(), file, self.salt, self.key.clone()).map_err(|_| changed())?;
        Ok(std::mem::take(&mut { vault }.contents))
    }

    /// Apply `edit` to the Credentials as saved now and save them, so a change made in another
    /// Komando process meanwhile is kept, not overwritten. Processes take turns through a lock
    /// file next to the Vault; the system releases it if a process ends while holding it. What
    /// is shown here is updated only once the change is on disk.
    fn change<T>(&mut self, edit: impl FnOnce(&mut Contents) -> Result<T>) -> Result<T> {
        let _turn = take_turn(&self.path)?;
        let mut contents = self.latest()?;
        let result = edit(&mut contents)?;
        self.write(&contents)?;
        self.contents = contents;
        Ok(result)
    }

    /// Re-encrypt the Vault under `new`, with a new salt, once `current` opens it, and return
    /// it unlocked with the new key. Slow (two key derivations): keep it off the UI thread.
    /// It takes its turn like any change, so a Credential another Komando process saves
    /// meanwhile is kept; that process, still on the old key, then can't save until it
    /// unlocks again (see `latest`). A failed write leaves the old password in place.
    pub fn change_master_password(dir: &Path, current: &str, new: &str) -> Result<Self> {
        if new.chars().count() < 8 {
            bail!("The new master password needs at least 8 characters.");
        }
        let path = Self::path_in(dir);
        let _turn = take_turn(&path)?;
        let mut vault = Self::unlock(dir, current).map_err(|err| {
            if err.to_string() == WRONG_PASSWORD { anyhow!(Self::WRONG_CURRENT_PASSWORD) } else { err }
        })?;
        let mut salt = [0u8; 16];
        rand::rng().fill_bytes(&mut salt);
        let kdf = KdfParams::DEFAULT;
        let rekeyed = Self { path, kdf, salt, key: derive_key(new, &salt, kdf)?, contents: Contents::default() };
        rekeyed.write(&vault.contents)?;
        Ok(Self { contents: std::mem::take(&mut vault.contents), ..rekeyed })
    }

    pub fn get(&self, id: &str) -> Option<&Credential> {
        self.contents.credentials.get(id)
    }

    pub fn list(&self) -> impl Iterator<Item = (&CredentialId, &Credential)> {
        self.contents.credentials.iter()
    }

    /// Store a new Credential and return its id.
    pub fn add(&mut self, credential: Credential) -> Result<CredentialId> {
        refuse_password(&credential)?;
        self.change(|contents| {
            let id = new_id();
            contents.credentials.insert(id.clone(), credential);
            Ok(id)
        })
    }

    /// Replace the secret of an existing Credential (e.g. after a password change).
    /// Every Host that shares it picks up the new secret.
    pub fn replace(&mut self, id: &str, credential: Credential) -> Result<()> {
        refuse_password(&credential)?;
        self.change(|contents| match contents.credentials.get_mut(id) {
            Some(previous) => {
                *previous = credential;
                Ok(())
            }
            None => bail!("unknown credential"),
        })
    }

    /// Replace an existing password Credential in place, checking the latest on-disk Vault so
    /// remembering a password never overwrites a saved private key.
    pub fn replace_password(&mut self, id: &str, credential: Credential) -> Result<ReplacePassword> {
        refuse_password(&credential)?;
        let _turn = take_turn(&self.path)?;
        let mut contents = self.latest()?;
        match contents.credentials.get_mut(id) {
            Some(previous) if matches!(previous.secret, Secret::Password { .. }) => {
                *previous = credential;
                self.write(&contents)?;
                self.contents = contents;
                Ok(ReplacePassword::Replaced)
            }
            Some(_) => {
                self.contents = contents;
                Ok(ReplacePassword::HasKey)
            }
            None => {
                self.contents = contents;
                Ok(ReplacePassword::Missing(credential))
            }
        }
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.change(|contents| {
            contents.credentials.remove(id);
            Ok(())
        })
    }
}

/// An error for a password where a policy keeps them out of the Vault. Every way of saving one
/// ends here, whatever the page it was typed on offered.
fn refuse_password(credential: &Credential) -> Result<()> {
    if matches!(credential.secret, Secret::Password { .. }) && crate::policy::current().disable_saved_passwords {
        bail!(crate::policy::NO_SAVED_PASSWORDS);
    }
    Ok(())
}

/// Outcome of replacing a password Credential in place.
#[derive(Debug)]
pub enum ReplacePassword {
    Replaced,
    HasKey,
    Missing(Credential),
}

/// Wait for this process's turn to change the Vault at `path`, through a lock file next to
/// it. The turn ends when the returned file is dropped, or the process ends.
fn take_turn(path: &Path) -> Result<fs::File> {
    let mut lock_name = path.file_name().unwrap_or_default().to_os_string();
    lock_name.push(".lock");
    let lock_path = path.with_file_name(lock_name);
    let lock = crate::model::private_file_options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("opening {}", lock_path.display()))?;
    lock.lock().with_context(|| format!("locking {}", lock_path.display()))?;
    Ok(lock)
}

/// Hard bounds on Argon2id parameters read from `vault.json` so a damaged or tampered file
/// cannot force gigabytes of allocation or freeze unlock indefinitely.
const MAX_KDF_MEMORY_KIB: u32 = 1024 * 1024; // 1 GiB
const MAX_KDF_ITERATIONS: u32 = 64;
const MAX_KDF_PARALLELISM: u32 = 16;

fn derive_key(password: &str, salt: &[u8], kdf: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    if kdf.memory_kib > MAX_KDF_MEMORY_KIB || kdf.iterations > MAX_KDF_ITERATIONS || kdf.parallelism > MAX_KDF_PARALLELISM {
        bail!("the vault file has unsupported KDF parameters");
    }
    let params = Params::new(kdf.memory_kib, kdf.iterations, kdf.parallelism, Some(32))
        .map_err(|e| anyhow!("invalid KDF parameters: {e}"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|e| anyhow!("key derivation failed: {e}"))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("komando-vault-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(super) fn password(p: &str) -> Credential {
        Credential { label: "ops".into(), secret: Secret::Password { password: p.into() } }
    }

    #[test]
    fn roundtrip() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("hunter2")).unwrap();
        drop(v);
        let v = Vault::unlock(&dir, "correct horse").unwrap();
        assert_eq!(v.get(&id), Some(&password("hunter2")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_policy_keeps_passwords_out_but_not_keys() {
        use crate::policy::{Policy, TEST_POLICY};
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let earlier = v.add(password("hunter2")).unwrap();
        TEST_POLICY.set(Policy { disable_saved_passwords: true, ..Policy::default() });
        assert!(v.add(password("new")).is_err());
        assert!(v.replace(&earlier, password("new")).is_err());
        assert!(v.replace_password(&earlier, password("new")).is_err());
        assert_eq!(v.get(&earlier), Some(&password("hunter2")), "one saved earlier stays");
        let key = Credential { label: "ops".into(), secret: Secret::PrivateKey { key: "KEY".into(), passphrase: None } };
        assert!(v.add(key).is_ok());
        TEST_POLICY.set(Policy::default());
        fs::remove_dir_all(dir).ok();
    }

    /// Regression: two Komando processes share one Vault (Linux and macOS have no single-
    /// instance guard; on Windows the elevated shell window is a second full process). A
    /// credential saved in one must survive a later save in the other.
    #[test]
    fn a_second_process_saving_does_not_drop_the_firsts_credential() {
        let dir = temp_dir();
        Vault::create(&dir, "correct horse").unwrap();
        let mut first = Vault::unlock(&dir, "correct horse").unwrap();
        let mut second = Vault::unlock(&dir, "correct horse").unwrap();
        let a = first.add(password("from the main window")).unwrap();
        let b = second.add(password("from the admin window")).unwrap();
        let reopened = Vault::unlock(&dir, "correct horse").unwrap();
        fs::remove_dir_all(&dir).ok();
        assert!(reopened.get(&b).is_some());
        assert!(reopened.get(&a).is_some(), "the first process's credential was overwritten");
    }

    #[test]
    fn wrong_password_is_rejected() {
        let dir = temp_dir();
        Vault::create(&dir, "correct horse").unwrap();
        let err = Vault::unlock(&dir, "wrong horse!").err().unwrap();
        assert_eq!(err.to_string(), "Wrong master password.");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn tampering_is_detected() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        v.add(password("hunter2")).unwrap();
        let path = Vault::path_in(&dir);
        let mut file: VaultFile = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut ct = B64.decode(&file.ciphertext).unwrap();
        ct[0] ^= 1;
        file.ciphertext = B64.encode(ct);
        fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();
        assert!(Vault::unlock(&dir, "correct horse").is_err());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn secrets_are_not_stored_in_plain_text() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        v.add(password("very-secret-value")).unwrap();
        let raw = fs::read_to_string(Vault::path_in(&dir)).unwrap();
        assert!(!raw.contains("very-secret-value"));
        fs::remove_dir_all(dir).ok();
    }

    /// Written into a buffer that never grew, so no copy of the secrets is left behind unwiped.
    #[test]
    fn credentials_are_encoded_in_one_buffer() {
        let credentials = (0..50).map(|i| (format!("id{i}"), password(&format!("secret \"{i}\"
")))).collect();
        let contents = Contents { credentials };
        let plaintext = contents.to_plaintext().unwrap();
        assert_eq!(plaintext.capacity(), plaintext.len());
        assert_eq!(*plaintext, serde_json::to_vec(&contents).unwrap(), "the format is the same");
    }

    #[test]
    fn replacing_a_shared_credential_keeps_its_id() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("old")).unwrap();
        v.replace(&id, password("new")).unwrap();
        let v = Vault::unlock(&dir, "correct horse").unwrap();
        assert_eq!(v.get(&id), Some(&password("new")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn failed_add_does_not_leave_an_unsaved_credential() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        crate::model::FAIL_WRITES.set(true);
        assert!(v.add(password("not saved")).is_err());
        assert_eq!(v.list().count(), 0);
        crate::model::FAIL_WRITES.set(false);
        v.add(password("saved")).unwrap();
        let reopened = Vault::unlock(&dir, "correct horse").unwrap();
        assert_eq!(reopened.list().count(), 1);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn failed_replace_keeps_the_saved_credential() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("old")).unwrap();
        crate::model::FAIL_WRITES.set(true);
        assert!(v.replace(&id, password("new")).is_err());
        assert_eq!(v.get(&id), Some(&password("old")));
        crate::model::FAIL_WRITES.set(false);
        v.add(password("another")).unwrap();
        let reopened = Vault::unlock(&dir, "correct horse").unwrap();
        assert_eq!(reopened.get(&id), Some(&password("old")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn failed_remove_keeps_the_saved_credential() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("saved")).unwrap();
        crate::model::FAIL_WRITES.set(true);
        assert!(v.remove(&id).is_err());
        assert_eq!(v.get(&id), Some(&password("saved")));
        crate::model::FAIL_WRITES.set(false);
        v.add(password("another")).unwrap();
        let reopened = Vault::unlock(&dir, "correct horse").unwrap();
        assert_eq!(reopened.get(&id), Some(&password("saved")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn short_master_password_is_refused() {
        let dir = temp_dir();
        assert!(Vault::create(&dir, "short").is_err());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn an_existing_vault_is_never_overwritten() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("hunter2")).unwrap();
        drop(v);
        assert!(Vault::create(&dir, "another horse").is_err());
        let v = Vault::unlock(&dir, "correct horse").unwrap();
        assert_eq!(v.get(&id), Some(&password("hunter2")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn changing_the_master_password_keeps_every_credential() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("hunter2")).unwrap();
        let salt = v.salt;
        let changed = Vault::change_master_password(&dir, "correct horse", "battery staple").unwrap();
        assert_eq!(changed.get(&id), Some(&password("hunter2")));
        assert_ne!(changed.salt, salt, "a new password gets a new salt");
        assert_eq!(Vault::unlock(&dir, "correct horse").err().unwrap().to_string(), "Wrong master password.");
        let reopened = Vault::unlock(&dir, "battery staple").unwrap();
        assert_eq!(reopened.get(&id), Some(&password("hunter2")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_wrong_current_or_short_new_master_password_changes_nothing() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let id = v.add(password("hunter2")).unwrap();
        let err = Vault::change_master_password(&dir, "wrong horse!", "battery staple").err().unwrap();
        assert_eq!(err.to_string(), "The current master password is wrong.");
        assert!(Vault::change_master_password(&dir, "correct horse", "short").is_err());
        crate::model::FAIL_WRITES.set(true);
        assert!(Vault::change_master_password(&dir, "correct horse", "battery staple").is_err());
        crate::model::FAIL_WRITES.set(false);
        assert_eq!(Vault::unlock(&dir, "correct horse").unwrap().get(&id), Some(&password("hunter2")));
        fs::remove_dir_all(dir).ok();
    }

    /// Another Komando process still holds the old key: its next save must fail, not write the
    /// Vault back under the old password.
    #[test]
    fn another_process_cannot_save_under_the_old_master_password() {
        let dir = temp_dir();
        let mut other = Vault::create(&dir, "correct horse").unwrap();
        let kept = other.add(password("saved before the change")).unwrap();
        let changed = Vault::change_master_password(&dir, "correct horse", "battery staple").unwrap();
        assert!(changed.get(&kept).is_some());
        let err = other.add(password("too late")).err().unwrap();
        assert!(err.to_string().contains("master password was changed"), "{err}");
        let reopened = Vault::unlock(&dir, "battery staple").unwrap();
        assert_eq!(reopened.list().count(), 1);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn excessive_kdf_parameters_are_refused_before_allocating() {
        let dir = temp_dir();
        Vault::create(&dir, "correct horse").unwrap();
        let path = Vault::path_in(&dir);
        let mut file: VaultFile = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        file.kdf.memory_kib = MAX_KDF_MEMORY_KIB + 1;
        fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();
        let err = Vault::unlock(&dir, "correct horse").err().unwrap();
        assert!(err.to_string().contains("unsupported KDF parameters"), "{err}");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_vault_creations_do_not_overwrite_each_other() {
        let dir = temp_dir();
        let d1 = dir.clone();
        let d2 = dir.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();
        let t1 = std::thread::spawn(move || {
            b1.wait();
            Vault::create(&d1, "first master pass")
        });
        let t2 = std::thread::spawn(move || {
            b2.wait();
            Vault::create(&d2, "second master pass")
        });
        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();
        assert_eq!(r1.is_ok() as u8 + r2.is_ok() as u8, 1, "exactly one creation must succeed");
        let winner_pass = if r1.is_ok() { "first master pass" } else { "second master pass" };
        let mut winner = r1.or(r2).unwrap();
        let id = winner.add(password("kept")).unwrap();
        assert_eq!(Vault::unlock(&dir, winner_pass).unwrap().get(&id), Some(&password("kept")));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn replace_password_never_overwrites_a_private_key() {
        let dir = temp_dir();
        let mut v = Vault::create(&dir, "correct horse").unwrap();
        let key_cred = Credential {
            label: "deploy".into(),
            secret: Secret::PrivateKey { key: "-----BEGIN OPENSSH PRIVATE KEY-----\n...".into(), passphrase: None },
        };
        let key_id = v.add(key_cred.clone()).unwrap();
        let pw_id = v.add(password("old")).unwrap();

        assert!(matches!(v.replace_password(&key_id, password("new")).unwrap(), ReplacePassword::HasKey));
        assert_eq!(Vault::unlock(&dir, "correct horse").unwrap().get(&key_id), Some(&key_cred));

        assert!(matches!(v.replace_password(&pw_id, password("new")).unwrap(), ReplacePassword::Replaced));
        assert_eq!(Vault::unlock(&dir, "correct horse").unwrap().get(&pw_id), Some(&password("new")));

        assert!(matches!(v.replace_password("missing-id", password("new")).unwrap(), ReplacePassword::Missing(_)));
        fs::remove_dir_all(dir).ok();
    }
}
