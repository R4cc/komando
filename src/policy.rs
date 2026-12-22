//! What the organization that manages this computer has switched off (see
//! docs/adr/0032-managed-policies.md and docs/deployment.md).
//!
//! A policy only ever takes something away, and applies on top of the user's own settings
//! without changing them: once it is lifted, their choices count again. It is read once, at the
//! first use, so a change applies the next time Komando starts.

use serde::Deserialize;

/// Shown beside a control a policy has switched off.
pub const MANAGED: &str = "Managed by your organization";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Policy {
    /// Never ask GitHub for a new version, nor install one.
    pub disable_updates: bool,
    /// Never send the usage ping, nor ask about it.
    pub disable_usage_statistics: bool,
    /// Never save the commands typed in Sessions.
    pub disable_command_history: bool,
}

#[cfg(not(windows))]
impl Policy {
    /// What applies when a policy file is there but can't be read: whoever set it wanted something
    /// switched off, and which can't be told.
    const ALL: Self = Self { disable_updates: true, disable_usage_statistics: true, disable_command_history: true };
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
        std::cell::Cell::new(Policy { disable_updates: false, disable_usage_statistics: false, disable_command_history: false })
    };
}

/// Group Policy's registry values, for the computer or the user: either switches something off.
/// Only an administrator can write to these keys.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn read() -> Policy {
    use windows::core::w;
    Policy {
        disable_updates: registry_switch(w!("DisableUpdates")),
        disable_usage_statistics: registry_switch(w!("DisableUsageStatistics")),
        disable_command_history: registry_switch(w!("DisableCommandHistory")),
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn registry_switch(name: windows::core::PCWSTR) -> bool {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().any(|root| {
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
            ERROR_SUCCESS => value != 0,
            ERROR_FILE_NOT_FOUND => false,
            // Set, but not as a DWORD, or not readable: whoever set it wanted it switched off.
            err => {
                log::error!("Reading a policy from the registry failed, so it counts as set: {err:?}");
                true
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
        for broken in ["disable_updates = \"yes\"", "disable_updates"] {
            std::fs::write(&path, broken).unwrap();
            assert_eq!(read_file(&path), Policy::ALL, "{broken}");
        }
        std::fs::remove_file(path).unwrap();
    }
}
