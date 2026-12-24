//! What the organization that manages this computer has switched off (see
//! docs/adr/0032-managed-policies.md and docs/deployment.md).
//!
//! A policy only ever takes something away, and applies on top of the user's own settings
//! without changing them: once it is lifted, their choices count again. It is read once, at the
//! first use, so a change applies the next time Komando starts.

use serde::Deserialize;

use crate::model::Protocol;
use crate::model::SHORTEST_AUTO_LOCK;

/// Shown beside a control a policy has switched off or limits.
pub const MANAGED: &str = "Managed by your organization";
/// Why a password isn't saved, under `disable_saved_passwords`.
pub const NO_SAVED_PASSWORDS: &str = "Your organization doesn't allow saving passwords.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Policy {
    /// Never ask GitHub for a new version, nor install one.
    pub disable_updates: bool,
    /// Never send the usage ping, nor ask about it.
    pub disable_usage_statistics: bool,
    /// Never save the commands typed in Sessions.
    pub disable_command_history: bool,
    /// Never save a password in the Vault. Keys still can be, and passwords saved earlier stay.
    pub disable_saved_passwords: bool,
    /// Never open a Telnet Session.
    pub disable_telnet: bool,
    /// Never open an FTP Session, with or without TLS.
    pub disable_ftp: bool,
    /// Never use SHA-1 or CBC for SSH, nor ask about it (see `session::outdated`).
    pub disable_outdated_ssh: bool,
    /// Never offer to trust another Host Key for a server that already has a trusted one.
    pub disable_changed_host_keys: bool,
    /// The longest the Vault may stay unlocked without use, in minutes; `None` sets no limit.
    pub vault_auto_lock_minutes: Option<u32>,
}

impl Policy {
    /// The auto-lock time in force when the user chose `minutes` (0: until Komando closes).
    pub fn auto_lock(&self, minutes: u32) -> u32 {
        match self.vault_auto_lock_minutes.filter(|limit| *limit > 0) {
            Some(limit) if minutes == 0 || minutes > limit => limit,
            _ => minutes,
        }
    }

    /// Whether Sessions of this kind may not be opened.
    pub fn blocks(&self, protocol: Protocol) -> bool {
        match protocol {
            Protocol::Telnet => self.disable_telnet,
            Protocol::Ftp => self.disable_ftp,
            _ => false,
        }
    }
}

#[cfg(not(windows))]
impl Policy {
    /// What applies when a policy file is there but can't be read: whoever set it wanted something
    /// switched off, and which can't be told.
    const ALL: Self = Self {
        disable_updates: true,
        disable_usage_statistics: true,
        disable_command_history: true,
        disable_saved_passwords: true,
        disable_telnet: true,
        disable_ftp: true,
        disable_outdated_ssh: true,
        disable_changed_host_keys: true,
        vault_auto_lock_minutes: Some(SHORTEST_AUTO_LOCK),
    };
}

/// The policy in force for this run.
#[cfg(not(test))]
pub fn current() -> Policy {
    static POLICY: std::sync::OnceLock<Policy> = std::sync::OnceLock::new();
    *POLICY.get_or_init(|| {
        let policy = read();
        if policy != Policy::default() {
            log::info!("Managed by policy: {policy:?}");
        }
        policy
    })
}

/// Tests don't depend on the computer they run on: no policy, unless they set one.
#[cfg(test)]
pub fn current() -> Policy {
    TEST_POLICY.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_POLICY: std::cell::Cell<Policy> = const {
        std::cell::Cell::new(Policy {
            disable_updates: false,
            disable_usage_statistics: false,
            disable_command_history: false,
            disable_saved_passwords: false,
            disable_telnet: false,
            disable_ftp: false,
            disable_outdated_ssh: false,
            disable_changed_host_keys: false,
            vault_auto_lock_minutes: None,
        })
    };
}

/// Group Policy's registry values, for the computer or the user: either switches something off,
/// and the shorter of two limits counts. Only an administrator can write to these keys.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn read() -> Policy {
    use windows::core::w;
    let switch = |name| registry_values(name).any(|value| value.is_none_or(|value| value != 0));
    Policy {
        disable_updates: switch(w!("DisableUpdates")),
        disable_usage_statistics: switch(w!("DisableUsageStatistics")),
        disable_command_history: switch(w!("DisableCommandHistory")),
        disable_saved_passwords: switch(w!("DisableSavedPasswords")),
        disable_telnet: switch(w!("DisableTelnet")),
        disable_ftp: switch(w!("DisableFtp")),
        disable_outdated_ssh: switch(w!("DisableOutdatedSsh")),
        disable_changed_host_keys: switch(w!("DisableChangedHostKeys")),
        vault_auto_lock_minutes: registry_values(w!("VaultAutoLockMinutes"))
            .map(|value| value.unwrap_or(SHORTEST_AUTO_LOCK))
            .filter(|minutes| *minutes > 0)
            .min(),
    }
}

/// The policy value `name` where it is set, for the computer and for the user. `None` for one
/// that isn't a DWORD or can't be read: whoever set it wanted something restricted.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn registry_values(name: windows::core::PCWSTR) -> impl Iterator<Item = Option<u32>> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().filter_map(move |root| {
        let mut value = 0u32;
        let mut bytes = std::mem::size_of::<u32>() as u32;
        // SAFETY: `value` has room for the `bytes` a DWORD takes, and both outlive the call.
        let read = unsafe {
            RegGetValueW(
                root,
                w!(r"Software\Policies\Komando"),
                name,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut bytes),
            )
        };
        match read {
            ERROR_SUCCESS => Some(Some(value)),
            ERROR_FILE_NOT_FOUND => None,
            err => {
                log::error!("Reading a policy from the registry failed, so it counts as set: {err:?}");
                Some(None)
            }
        }
    })
}

#[cfg(not(windows))]
#[cfg_attr(test, allow(dead_code))]
fn read() -> Policy {
    read_file(std::path::Path::new(if cfg!(target_os = "macos") {
        "/Library/Application Support/Komando/policy.toml"
    } else {
        "/etc/komando/policy.toml"
    }))
}

/// The policy in the file at `path`, which only an administrator can write to.
#[cfg(not(windows))]
fn read_file(path: &std::path::Path) -> Policy {
    let read = match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(anyhow::Error::from),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Policy::default(),
        Err(err) => Err(err.into()),
    };
    read.unwrap_or_else(|err| {
        log::error!("Reading {} failed, so every policy applies: {err:#}", path.display());
        Policy::ALL
    })
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn a_policy_file_switches_off_what_it_names() {
        let path = std::env::temp_dir().join(format!("komando-policy-{}.toml", uuid::Uuid::new_v4()));
        assert_eq!(read_file(&path), Policy::default(), "no file, no policy");
        std::fs::write(&path, "disable_updates = true\ndisable_command_history = false\nfrom_a_later_version = 1\n").unwrap();
        assert_eq!(read_file(&path), Policy { disable_updates: true, ..Policy::default() });
        std::fs::write(&path, "disable_telnet = true\nvault_auto_lock_minutes = 15\n").unwrap();
        assert_eq!(read_file(&path), Policy { disable_telnet: true, vault_auto_lock_minutes: Some(15), ..Policy::default() });
        for broken in ["disable_updates = \"yes\"", "disable_updates", "vault_auto_lock_minutes = -1"] {
            std::fs::write(&path, broken).unwrap();
            assert_eq!(read_file(&path), Policy::ALL, "{broken}");
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_limit_only_shortens_the_auto_lock() {
        assert_eq!(Policy::default().auto_lock(0), 0);
        let limited = Policy { vault_auto_lock_minutes: Some(15), ..Policy::default() };
        assert_eq!(limited.auto_lock(0), 15, "until restart is longer than any limit");
        assert_eq!(limited.auto_lock(60), 15);
        assert_eq!(limited.auto_lock(5), 5, "a shorter choice stays");
        assert_eq!(Policy { vault_auto_lock_minutes: Some(0), ..Policy::default() }.auto_lock(60), 60, "0 sets no limit");
    }
}
