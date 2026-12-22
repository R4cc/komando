//! Daily copies of the Hosts and Projects file, to go back to when it can't be read: after a
//! disk error, or a file damaged by another program.
//!
//! Only this file is copied. The Vault isn't: old copies of it would keep deleted Credentials
//! and open with a master password the user has since changed.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::NaiveDate;

use crate::model::{Library, Versioned, create_private_dir, parse_toml, write_atomic};

/// The folder in the data folder that holds the copies, one for each day Komando was used.
const DIR: &str = "backups";
/// How many days are kept.
const KEEP: usize = 7;

fn path_for(dir: &Path, day: NaiveDate) -> PathBuf {
    dir.join(DIR).join(format!("library-{}.toml", day.format("%Y-%m-%d")))
}

/// The day of a copy, by its name. `None` for any other file.
fn day_of(path: &Path) -> Option<NaiveDate> {
    let day = path.file_name()?.to_str()?.strip_prefix("library-")?.strip_suffix(".toml")?;
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

/// The copies in the data folder `dir`, newest first.
fn copies(dir: &Path) -> Vec<(NaiveDate, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir.join(DIR)) else { return vec![] };
    let mut copies: Vec<_> = entries.flatten().filter_map(|entry| Some((day_of(&entry.path())?, entry.path()))).collect();
    copies.sort_by(|a, b| b.cmp(a));
    copies
}

/// Copy the Library file in `dir`, which was just read without trouble, as today's copy.
pub fn refresh(dir: &Path) {
    back_up(dir, chrono::Local::now().date_naive(), true);
}

/// Copy the Library file in `dir`, which was just saved, unless today already has a copy: a
/// Komando left open for days isn't started again to make one.
pub fn after_save(dir: &Path) {
    back_up(dir, chrono::Local::now().date_naive(), false);
}

fn back_up(dir: &Path, today: NaiveDate, replace: bool) {
    let to = path_for(dir, today);
    if !replace && to.exists() {
        return;
    }
    let copied = || -> Result<()> {
        let bytes = match fs::read(dir.join(Library::FILE)) {
            Ok(bytes) => bytes,
            // Nothing saved yet.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        if fs::read(&to).is_ok_and(|copy| copy == bytes) {
            return Ok(());
        }
        create_private_dir(&dir.join(DIR))?;
        write_atomic(&to, &bytes)?;
        for (_, old) in copies(dir).into_iter().skip(KEEP) {
            fs::remove_file(old)?;
        }
        Ok(())
    };
    // Not worth a message: the file itself is fine.
    if let Err(err) = copied() {
        log::warn!("Backing up Hosts and Projects: {err:#}");
    }
}

/// The newest copy in `dir` that can be read, and its day.
pub(crate) fn newest(dir: &Path) -> Option<(NaiveDate, Library)> {
    copies(dir).into_iter().find_map(|(day, path)| {
        let read = fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|text| parse_toml(&text, Library::VERSION));
        match read {
            Ok(Versioned::Known(library)) => Some((day, library)),
            Ok(Versioned::Newer { .. }) => None,
            Err(err) => {
                log::warn!("Skipping the backup {}: {err:#}", path.display());
                None
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Project;

    fn day(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    fn library(name: &str) -> Library {
        let project = format!("id = \"{name}\"\nname = \"{name}\"\ncolor = \"red\"");
        Library { projects: vec![toml::from_str::<Project>(&project).unwrap()], ..Library::default() }
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("komando-backup-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_week_of_copies_is_kept_and_other_files_stay() {
        let dir = temp_dir();
        back_up(&dir, day(1), true);
        assert!(!dir.join(DIR).exists(), "nothing saved, nothing to copy");
        for d in 1..=10 {
            library(&format!("day {d}")).save(&dir).unwrap();
            back_up(&dir, day(d), false);
        }
        let own = dir.join(DIR).join("library-mine.toml");
        fs::write(&own, "").unwrap();
        library("later on day 10").save(&dir).unwrap();
        back_up(&dir, day(10), false);
        assert_eq!(newest(&dir), Some((day(10), library("day 10"))), "a save doesn't replace the day's copy");
        back_up(&dir, day(10), true);
        assert_eq!(newest(&dir), Some((day(10), library("later on day 10"))), "a start does");
        assert_eq!(copies(&dir).iter().map(|c| c.0).collect::<Vec<_>>(), (4..=10).rev().map(day).collect::<Vec<_>>());
        assert!(own.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_library_is_replaced_by_the_newest_readable_copy() {
        // Garbage, and what a power cut can leave: an empty file, or one full of zeros.
        for damage in ["not [ TOML", "", "\0\0\0\0"] {
            let dir = temp_dir();
            let saved = library("saved");
            saved.save(&dir).unwrap();
            back_up(&dir, day(1), true);
            fs::write(path_for(&dir, day(2)), "damaged too [").unwrap();
            let path = dir.join(Library::FILE);
            fs::write(&path, damage).unwrap();

            let (loaded, unreadable) = Library::load(&dir);
            assert_eq!(loaded, saved, "{damage:?}");
            let unreadable = unreadable.expect("the user is told");
            assert!(unreadable.message.contains("2026-01-01"), "{}", unreadable.message);
            assert!(unreadable.message.contains(".broken-"), "{}", unreadable.message);
            assert_eq!(unreadable.in_place, None);
            // Saved right away: the next start finds it even if nothing is changed until then.
            assert_eq!(Library::load(&dir), (saved, None));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_library_from_a_newer_komando_or_none_at_all_isnt_replaced_by_a_copy() {
        let dir = temp_dir();
        library("saved").save(&dir).unwrap();
        back_up(&dir, day(1), true);
        let path = dir.join(Library::FILE);
        let newer = format!("version = {}\nhosts = \"a new shape\"\n", Library::VERSION + 1);
        fs::write(&path, &newer).unwrap();
        assert_eq!(Library::load(&dir).0, Library::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);
        // Deleted by the user, to start over.
        fs::remove_file(&path).unwrap();
        assert_eq!(Library::load(&dir), (Library::default(), None));
        fs::remove_dir_all(dir).unwrap();
    }
}
