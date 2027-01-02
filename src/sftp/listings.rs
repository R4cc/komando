//! The folder listings a File Browser has seen, kept in memory so a folder opened again shows
//! at once while it is listed afresh (docs/adr/0027-folder-listings-are-kept-and-fetched-ahead.md).
//!
//! What is kept is only ever shown until the server's own listing arrives, so a listing that is
//! out of date costs a moment of old names, never a wrong action: every operation goes to the
//! server with the paths the user picked. Listings Komando knows it made wrong (it created,
//! renamed, moved, deleted or uploaded something there) are forgotten at once, so they never
//! show at all.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::Listing;

/// Most folders kept: the least recently opened go first.
const MAX_FOLDERS: usize = 256;
/// Most items kept over all folders, so a few huge folders can't take a lot of memory.
const MAX_ENTRIES: usize = 200_000;

#[derive(Default)]
pub struct Listings {
    /// Each folder's last listing, by the path the server listed it as (symlinks and `..`
    /// resolved).
    folders: FxHashMap<String, Kept>,
    /// Paths a folder was asked for as, where the server listed it as another: a symlink, or
    /// a path with `..` in it.
    aliases: FxHashMap<String, String>,
    /// Goes up with every use, so the folder used longest ago goes first.
    clock: u64,
    /// Items in all kept listings.
    entries: usize,
}

struct Kept {
    listing: Arc<Listing>,
    used: u64,
}

impl Listings {
    /// The last listing of the folder at `path`, if one is kept.
    pub fn get(&mut self, path: &str) -> Option<Arc<Listing>> {
        self.clock += 1;
        let clock = self.clock;
        let key = self.aliases.get(path).map_or(path, String::as_str);
        let kept = self.folders.get_mut(key)?;
        kept.used = clock;
        Some(Arc::clone(&kept.listing))
    }

    /// Whether a listing of the folder at `path` is kept.
    #[cfg(test)]
    fn contains(&self, path: &str) -> bool {
        self.folders.contains_key(self.resolve(path))
    }

    /// Keep `listing`, the folder asked for as `asked`.
    pub fn put(&mut self, asked: &str, listing: impl Into<Arc<Listing>>) {
        let listing = listing.into();
        // Too many items for the cache as a whole: such a folder is listed each time.
        if listing.entries.len() > MAX_ENTRIES / 4 {
            self.forget(&listing.path);
            // Nor may an alias from before lead `asked` to another folder's listing.
            self.aliases.remove(asked);
            return;
        }
        self.clock += 1;
        if asked == listing.path {
            // Once a link to another folder, now a folder itself: its own listing counts.
            self.aliases.remove(asked);
        } else {
            self.aliases.insert(asked.to_string(), listing.path.clone());
        }
        self.entries += listing.entries.len();
        if let Some(old) = self.folders.insert(listing.path.clone(), Kept { listing, used: self.clock }) {
            self.entries -= old.listing.entries.len();
        }
        while self.folders.len() > MAX_FOLDERS || self.entries > MAX_ENTRIES {
            let Some(oldest) = self.folders.iter().min_by_key(|(_, kept)| kept.used).map(|(path, _)| path.clone()) else { break };
            self.forget(&oldest);
        }
    }

    /// What is in folder `dir` changed: its listing is forgotten.
    pub fn changed_in(&mut self, dir: &str) {
        let key = self.resolve(dir).to_string();
        self.forget(&key);
        if key != dir {
            self.forget(dir);
        }
    }

    /// The item at `path` was created, replaced, renamed, moved or deleted: the listing of the
    /// folder it is in is forgotten, and if it is a folder, its own and those of every folder
    /// in it, which are no longer there (or not as they were).
    pub fn changed(&mut self, path: &str) {
        if let Some(parent) = super::parent(path) {
            self.changed_in(&parent);
        }
        if self.folders.is_empty() && self.aliases.is_empty() {
            return;
        }
        let resolved = self.resolve(path).to_string();
        let targets: &[&str] = if resolved == path { &[path] } else { &[path, resolved.as_str()] };
        let mut removed_any = false;
        for &target in targets {
            let prefix = format!("{}/", target.trim_end_matches('/'));
            let below = |folder: &str| folder == target || folder.starts_with(prefix.as_str());
            if !self.folders.is_empty() {
                let gone: Vec<String> = self.folders.keys().filter(|folder| below(folder)).cloned().collect();
                for folder in gone {
                    if let Some(old) = self.folders.remove(&folder) {
                        self.entries -= old.listing.entries.len();
                        removed_any = true;
                    }
                }
            }
            if !self.aliases.is_empty() {
                self.aliases.retain(|asked, _| !below(asked));
            }
        }
        if removed_any && !self.aliases.is_empty() {
            self.aliases.retain(|_, listed| self.folders.contains_key(listed));
        }
    }

    /// Drop least-recently-used folders until at most `max_folders` folders and `max_entries`
    /// items remain, keeping `keep` (typically the browser's current folder) even if it alone
    /// exceeds the entry budget. Returns whether anything was dropped.
    pub fn trim(&mut self, max_folders: usize, max_entries: usize, keep: Option<&str>) -> bool {
        if self.folders.len() <= max_folders && self.entries <= max_entries {
            return false;
        }
        let keep = keep.map(|path| self.resolve(path).to_string());
        // Sort evictable candidates once (`O(N log N)`) instead of scanning all folders and
        // pruning aliases on every single eviction (`O(N^2)`).
        let mut order: Vec<(u64, String)> = self
            .folders
            .iter()
            .filter(|(path, _)| keep.as_deref() != Some(path.as_str()))
            .map(|(path, kept)| (kept.used, path.clone()))
            .collect();
        order.sort_unstable_by_key(|&(used, _)| used);
        let mut dropped = false;
        for (_, path) in order {
            if self.folders.len() <= max_folders && self.entries <= max_entries {
                break;
            }
            if let Some(old) = self.folders.remove(&path) {
                self.entries -= old.listing.entries.len();
                dropped = true;
            }
        }
        if dropped {
            if !self.aliases.is_empty() {
                self.aliases.retain(|_, listed| self.folders.contains_key(listed));
                self.aliases.shrink_to_fit();
            }
            self.folders.shrink_to_fit();
        }
        dropped
    }

    /// Forget everything: the connection now leads somewhere else.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The path `path` was last listed as.
    fn resolve<'a>(&'a self, path: &'a str) -> &'a str {
        self.aliases.get(path).map_or(path, String::as_str)
    }

    fn forget(&mut self, folder: &str) {
        if let Some(old) = self.folders.remove(folder) {
            self.entries -= old.listing.entries.len();
        }
        if !self.aliases.is_empty() {
            self.aliases.retain(|_, listed| listed != folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sftp::{Access, Entry, Kind};

    fn listing(path: &str, names: &[&str]) -> Listing {
        let entries = names
            .iter()
            .map(|name| Entry {
                name: name.to_string(),
                path: crate::sftp::join(path, name),
                kind: Kind::Dir,
                link: false,
                broken_link: false,
                size: None,
                mtime: None,
                mode: None,
                uid: None,
                gid: None,
                access: Access::UNKNOWN,
            })
            .collect();
        Listing { path: path.to_string(), entries, access: Access::UNKNOWN }
    }

    fn names(listing: Option<Arc<Listing>>) -> Option<Vec<String>> {
        listing.map(|l| l.entries.iter().map(|e| e.name.clone()).collect())
    }

    #[test]
    fn a_link_replaced_by_a_folder_shows_the_folders_own_listing() {
        let mut listings = Listings::default();
        listings.put("/reports", listing("/archive", &["2025"]));
        listings.put("/reports", listing("/reports", &["q4"]));
        assert_eq!(listings.get("/reports").map(|l| l.path.clone()).as_deref(), Some("/reports"));
        assert_eq!(names(listings.get("/reports")), Some(vec!["q4".into()]));
        assert_eq!(names(listings.get("/archive")), Some(vec!["2025".into()]));
        // Grown too big to keep, it isn't shown as the old link's target either.
        listings.put("/docs", listing("/archive", &["2025"]));
        let many: Vec<String> = (0..=MAX_ENTRIES / 4).map(|i| format!("f{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        listings.put("/docs", listing("/docs", &many));
        assert!(listings.get("/docs").is_none());
    }

    #[test]
    fn a_folder_listed_before_comes_back_as_it_was() {
        let mut listings = Listings::default();
        assert!(listings.get("/srv").is_none());
        listings.put("/srv", listing("/srv", &["app", "logs"]));
        assert_eq!(names(listings.get("/srv")), Some(vec!["app".into(), "logs".into()]));
        // Listed again: the newer listing replaces it.
        listings.put("/srv", listing("/srv", &["app"]));
        assert_eq!(names(listings.get("/srv")), Some(vec!["app".into()]));
        assert_eq!(listings.entries, 1);
    }

    #[test]
    fn a_folder_asked_for_by_another_path_is_found_by_both() {
        let mut listings = Listings::default();
        listings.put("/home/ana/www", listing("/var/www", &["index.html"]));
        assert!(listings.contains("/home/ana/www"));
        assert!(listings.contains("/var/www"));
        // A change seen through the link forgets the folder it leads to.
        listings.changed("/home/ana/www/index.html");
        assert!(!listings.contains("/var/www"));
        assert!(!listings.contains("/home/ana/www"));
    }

    #[test]
    fn a_change_forgets_the_folder_it_is_in_and_everything_below_it() {
        let mut listings = Listings::default();
        for (path, items) in [("/", &["srv"][..]), ("/srv", &["app", "apple"]), ("/srv/app", &["conf"]), ("/srv/app/conf", &[]), ("/srv/apple", &[])] {
            listings.put(path, listing(path, items));
        }
        // "app" renamed or deleted: /srv lists it no more, and its folders are gone.
        listings.changed("/srv/app");
        assert!(!listings.contains("/srv"));
        assert!(!listings.contains("/srv/app"));
        assert!(!listings.contains("/srv/app/conf"));
        assert!(listings.contains("/srv/apple"), "a folder whose name only starts the same stays");
        assert!(listings.contains("/"), "the folder above the changed one's is as it was");
        assert_eq!(listings.entries, 1);
    }

    #[test]
    fn a_change_inside_a_folder_forgets_only_that_folder() {
        let mut listings = Listings::default();
        listings.put("/srv", listing("/srv", &["app"]));
        listings.put("/srv/app", listing("/srv/app", &["conf"]));
        // An upload finished in /srv/app.
        listings.changed_in("/srv/app");
        assert!(!listings.contains("/srv/app"));
        assert!(listings.contains("/srv"));
        // A new folder in /srv.
        listings.changed("/srv/new");
        assert!(!listings.contains("/srv"));
    }

    #[test]
    fn the_folders_used_longest_ago_go_first() {
        let mut listings = Listings::default();
        for i in 0..MAX_FOLDERS {
            listings.put(&format!("/d{i}"), listing(&format!("/d{i}"), &["x"]));
        }
        // Opened again: now the most recent.
        assert!(listings.get("/d0").is_some());
        listings.put("/new", listing("/new", &[]));
        assert_eq!(listings.folders.len(), MAX_FOLDERS);
        assert!(listings.contains("/d0"));
        assert!(!listings.contains("/d1"), "the oldest unused one made room");
        assert!(listings.contains("/new"));
    }

    #[test]
    fn huge_folders_are_not_kept_and_the_total_stays_bounded() {
        let mut listings = Listings::default();
        let many: Vec<String> = (0..MAX_ENTRIES / 4 + 1).map(|i| format!("f{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        listings.put("/huge", listing("/huge", &many));
        assert!(!listings.contains("/huge"));
        assert_eq!(listings.entries, 0);

        let quarter: Vec<String> = (0..MAX_ENTRIES / 4).map(|i| format!("f{i}")).collect();
        let quarter: Vec<&str> = quarter.iter().map(String::as_str).collect();
        for i in 0..5 {
            listings.put(&format!("/big{i}"), listing(&format!("/big{i}"), &quarter));
        }
        assert!(listings.entries <= MAX_ENTRIES);
        assert!(!listings.contains("/big0") && listings.contains("/big4"));
    }

    #[test]
    fn clearing_forgets_everything() {
        let mut listings = Listings::default();
        listings.put("/link", listing("/srv", &["a"]));
        listings.clear();
        assert!(!listings.contains("/srv") && !listings.contains("/link"));
        assert_eq!(listings.entries, 0);
    }

    #[test]
    fn trim_evicts_lru_folders_while_keeping_current_folder() {
        let mut listings = Listings::default();
        listings.put("/current", listing("/current", &["a", "b", "c"]));
        for i in 0..10 {
            listings.put(&format!("/d{i}"), listing(&format!("/d{i}"), &["x", "y"]));
        }
        // Even though /current is the oldest entry, keeping it preserves it while evicting older folders.
        assert!(listings.trim(3, 100, Some("/current")));
        assert_eq!(listings.folders.len(), 3);
        assert!(listings.contains("/current"));
        assert!(listings.contains("/d9") && listings.contains("/d8"));
        assert!(!listings.contains("/d0"));

        // Entry budget also evicts down to just the kept folder even when it exceeds max_entries.
        assert!(listings.trim(10, 2, Some("/current")));
        assert_eq!(listings.folders.len(), 1);
        assert!(listings.contains("/current"));
        assert_eq!(listings.entries, 3);
        // Trimming again when nothing else can be evicted is a no-op.
        assert!(!listings.trim(10, 2, Some("/current")));
    }
}
