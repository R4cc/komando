//! The open Sessions: which exist for which sidebar item, their numbers, labels and names,
//! which one is shown and what is shown once it goes, Split View, the item's tabs in the title
//! bar (ADR 0020), what closing one comes to, Ctrl+Tab's order, and the tabs Restore tabs on
//! start keeps.
//!
//! Plain data with no gpui context, so its rules are tested without a window. Each Session
//! carries a payload `P` with what only the UI needs (its view, file browser, subscriptions);
//! the rest of an entry changes only through `Sessions`.

use std::collections::{HashMap, HashSet};

use gpui::SharedString;

use super::{ItemKey, SessionKind};
use crate::model::{OpenTabs, Protocol, SavedTab};
use crate::session::Status;

pub(super) struct Sessions<P> {
    /// In the order they were opened.
    entries: Vec<Entry<P>>,
    next_id: usize,
    /// The highest number given to each item's Sessions of a kind since it last had none of
    /// that kind open (see `next_number`).
    numbers: HashMap<(ItemKey, Protocol), usize>,
    /// The Session shown in the main window.
    active: Option<usize>,
    /// The Session last shown for each item, so a click returns to it.
    last_shown: HashMap<ItemKey, usize>,
    /// Two Sessions side by side, shown while either is active.
    split: Option<Split>,
    /// The left pane's share of the split's width, 0.5 for halves (see `set_split`).
    split_ratio: f32,
    /// A split waiting for the new Session dropped into it.
    pending_split: Option<PendingSplit>,
    /// Goes up whenever something the saved tabs record may have changed (see `tabs`).
    revision: u64,
}

/// A way of ending a Session the user asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EndRequest {
    /// ×, Close session in the title bar and the nav: a Session still printing output asks
    /// first, so a stray click doesn't end a long job.
    Close,
    /// Ctrl+Shift+W: as `Close`, except that a connected Remote Desktop asks first. Programs on
    /// the remote side use the same keys, and ending a desktop can't be undone.
    CloseByKey,
    /// The menus' Close, and a close already confirmed: no question.
    CloseNow,
    /// Disconnect: end the connection, keeping the Session and its output.
    Disconnect,
}

/// What a request to end a Session comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ending {
    /// End its connection and keep it, with its output, to reconnect or close later.
    Disconnect,
    /// End it and take it out of the sidebar.
    Remove,
    /// Ask first.
    Ask(Question),
    /// Nothing to do (already disconnected, or gone).
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Question {
    /// Close it although it is still printing output?
    CloseWhilePrinting,
    /// Disconnect it although it is still printing output?
    DisconnectWhilePrinting,
    /// Ctrl+Shift+W on a connected Remote Desktop: close it?
    CloseDesktopByKey,
}

/// What ending all of an item's Sessions comes to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum EndingAll {
    /// Close these, all of them.
    Remove(Vec<usize>),
    /// Ask first: `printing` of the `count` Sessions are still printing output.
    Ask { printing: usize, count: usize },
}

/// How far the divider of a split can go: each pane keeps at least this share of the width.
pub(super) const SPLIT_RATIO_LIMITS: (f32, f32) = (0.15, 0.85);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Side {
    Left,
    Right,
}

impl Side {
    fn opposite(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// Two Sessions side by side. It is remembered while another Session is shown and comes
/// back when either of its two is activated again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Split {
    pub left: usize,
    pub right: usize,
}

impl Split {
    /// `placed` on `side`, `other` on the other one.
    fn new(side: Side, placed: usize, other: usize) -> Self {
        match side {
            Side::Left => Split { left: placed, right: other },
            Side::Right => Split { left: other, right: placed },
        }
    }

    pub fn contains(&self, id: usize) -> bool {
        self.left == id || self.right == id
    }

    fn at(&self, side: Side) -> usize {
        match side {
            Side::Left => self.left,
            Side::Right => self.right,
        }
    }

    /// The split with `new` where `old` was.
    fn replace(self, old: usize, new: usize) -> Self {
        Split {
            left: if self.left == old { new } else { self.left },
            right: if self.right == old { new } else { self.right },
        }
    }

    pub fn other(&self, id: usize) -> Option<usize> {
        if self.left == id {
            Some(self.right)
        } else if self.right == id {
            Some(self.left)
        } else {
            None
        }
    }
}

/// A split waiting for its new Session, which may first need the Vault unlocked.
pub(super) struct PendingSplit {
    item: ItemKey,
    partner: usize,
    side: Side,
}

/// How a drop on one half plays out.
enum Placement {
    /// The two Sessions of the split trade places.
    Swap,
    /// This Session goes there.
    Existing(usize),
    /// A new Session of the item goes there.
    New,
}

/// What putting an item in the split did, for the caller to finish.
pub(super) enum Placed {
    /// The split is set: show this Session.
    Show(usize),
    /// The split is set with this Session in it: show it, and reconnect it if it dropped.
    Existing(usize),
    /// A new Session of the item goes there: open one, after `wait_for_split`.
    New(PendingSplit),
}

/// What showing a Session comes to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Shown {
    /// It is the main window's Session now.
    Here,
    /// A desktop in a window of its own: that window is to come to the front instead.
    InOwnWindow,
    /// No such Session.
    Gone,
}

/// Sessions taken out of the list, and what the main window shows next if the shown one was
/// among them.
pub(super) struct Removed<P> {
    pub entries: Vec<Entry<P>>,
    pub show: Option<usize>,
}

/// One of an item's tabs in the title bar (see `Sessions::tabs_of`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Tab {
    /// A kind of Session the item offers, or has its main Session open: it stays while that
    /// Session is closed, and a click opens it again.
    Main { protocol: Protocol, session: Option<usize> },
    /// Another Session of a kind, after that kind's main tab. Closing it takes the tab away.
    Extra { protocol: Protocol, session: usize },
}

impl Tab {
    pub fn session(&self) -> Option<usize> {
        match *self {
            Tab::Main { session, .. } => session,
            Tab::Extra { session, .. } => Some(session),
        }
    }

    pub fn protocol(&self) -> Protocol {
        match *self {
            Tab::Main { protocol, .. } | Tab::Extra { protocol, .. } => protocol,
        }
    }
}

/// One open Session.
pub(super) struct Entry<P> {
    id: usize,
    item: ItemKey,
    kind: SessionKind,
    /// "web01", "web01 #2" when the same Host is open twice, "web01 · Files" or
    /// "win-build · RDP".
    label: SharedString,
    /// Its number among the item's Sessions of its kind. 1 is the kind's main Session, the
    /// one its main tab stands for; the others are one past the highest given to the kind
    /// since the item last had none of it open (see `next_number`).
    number: usize,
    /// A name given with Rename session…, shown instead of the shell's title.
    name: Option<SharedString>,
    /// Its view's status, copied here when it changes. The sidebar reads this rather than the
    /// view: reading a terminal while rendering makes gpui redraw the whole window on every bit
    /// of output it gets, even when it isn't on screen.
    status: Status,
    /// Output is streaming in (a command at work), copied here like `status`.
    busy: bool,
    /// The latest attempt to connect got through. Until it does, ending means it failed.
    reached: bool,
    /// A Remote Desktop dragged out into a window of its own.
    own_window: bool,
    pub ui: P,
}

impl<P> Entry<P> {
    pub fn id(&self) -> usize {
        self.id
    }

    pub fn item(&self) -> &ItemKey {
        &self.item
    }

    /// The Project it was opened from; `None` for a standalone Local Shell or a Serial Port.
    pub fn project_id(&self) -> Option<&str> {
        match &self.item {
            ItemKey::Host { project, .. } => Some(project),
            ItemKey::Shell { project, .. } => project.as_deref(),
            ItemKey::Serial { .. } => None,
        }
    }

    pub fn kind(&self) -> &SessionKind {
        &self.kind
    }

    pub fn is_desktop(&self) -> bool {
        matches!(self.kind, SessionKind::Desktop { .. })
    }

    /// Its kind's main Session: the one its main tab stands for.
    pub fn is_main(&self) -> bool {
        self.number == 1
    }

    /// Which of its item's tabs it belongs to.
    pub fn protocol(&self) -> Protocol {
        self.kind.protocol()
    }

    pub fn label(&self) -> &SharedString {
        &self.label
    }

    pub fn number(&self) -> usize {
        self.number
    }

    pub fn name(&self) -> Option<&SharedString> {
        self.name.as_ref()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn own_window(&self) -> bool {
        self.own_window
    }

    pub fn is_live(&self) -> bool {
        !matches!(self.status, Status::Disconnected(_))
    }

    /// Its latest attempt to connect failed (timed out, refused, turned away) rather than
    /// ending after it connected or being closed by the user.
    pub fn failed(&self) -> bool {
        // A Serial Session waiting for its cable hasn't failed: it connects once it is in.
        matches!(&self.status, Status::Disconnected(reason)
            if !self.reached && reason != crate::session::CLOSED_BY_USER && reason != crate::session::serial::NOT_PLUGGED_IN)
    }
}

impl<P> Default for Sessions<P> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
            numbers: HashMap::new(),
            active: None,
            last_shown: HashMap::new(),
            split: None,
            split_ratio: 0.5,
            pending_split: None,
            revision: 0,
        }
    }
}

impl<P> Sessions<P> {
    /// Open a Session for `item`: it is numbered and labeled, and `make` builds its payload
    /// from its id and label (the view and its subscriptions need both). It starts connecting.
    pub fn add(&mut self, item: ItemKey, kind: SessionKind, base_label: &str, make: impl FnOnce(usize, &SharedString) -> P) -> usize {
        let number = self.next_number(&item, kind.protocol());
        let label = session_label(&kind, base_label, number);
        let id = self.next_id;
        self.next_id += 1;
        let ui = make(id, &label);
        self.entries.push(Entry {
            id,
            item,
            kind,
            label,
            number,
            name: None,
            status: Status::Connecting,
            reached: false,
            busy: false,
            own_window: false,
            ui,
        });
        self.take_pending_split(id);
        self.revision += 1;
        id
    }

    /// The number a new Session of a kind gets. 1, its kind's main Session, while the item
    /// has none; else one past the highest given to that kind since the item last had none
    /// of it open, so a number is never given to another Session while the item has Sessions
    /// of that kind, and a desktop never makes the second terminal "#3".
    fn next_number(&mut self, item: &ItemKey, protocol: Protocol) -> usize {
        let numbers: Vec<usize> = self.of(item).filter(|s| s.protocol() == protocol).map(|s| s.number).collect();
        let counter = (item.clone(), protocol);
        if numbers.is_empty() {
            self.numbers.remove(&counter);
        }
        let number = if !numbers.contains(&1) {
            1
        } else {
            let highest = numbers.iter().copied().max().unwrap_or(1);
            highest.max(self.numbers.get(&counter).copied().unwrap_or(0)) + 1
        };
        let given = self.numbers.get(&counter).copied().unwrap_or(0);
        self.numbers.insert(counter, number.max(given));
        number
    }

    pub fn get(&self, id: usize) -> Option<&Entry<P>> {
        self.entries.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: usize) -> Option<&mut Entry<P>> {
        self.entries.iter_mut().find(|s| s.id == id)
    }

    pub fn contains(&self, id: usize) -> bool {
        self.get(id).is_some()
    }

    /// Every Session, in the order they were opened.
    pub fn iter(&self) -> impl Iterator<Item = &Entry<P>> {
        self.entries.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Entry<P>> {
        self.entries.iter_mut()
    }

    /// An item's Sessions, in the order they were opened.
    pub fn of(&self, item: &ItemKey) -> impl Iterator<Item = &Entry<P>> {
        let item = item.clone();
        self.entries.iter().filter(move |s| s.item == item)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The Session shown in the main window.
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    pub fn active_entry(&self) -> Option<&Entry<P>> {
        self.get(self.active?)
    }

    /// The Session last shown for an item, while it is open.
    pub fn last_shown(&self, item: &ItemKey) -> Option<usize> {
        self.last_shown.get(item).copied()
    }

    /// Show a Session in the main window, unless it is a desktop in a window of its own. In a
    /// shown split, another Session of the focused pane's item takes that pane's place: each
    /// pane has its item's tabs, and they change only that pane (ADR 0030).
    pub fn activate(&mut self, id: usize) -> Shown {
        let Some(entry) = self.get(id) else { return Shown::Gone };
        if entry.own_window {
            return Shown::InOwnWindow;
        }
        let item = entry.item.clone();
        if let (Some(split), Some(active)) = (self.shown_split(), self.active)
            && !split.contains(id)
            && self.get(active).is_some_and(|shown| shown.item == item)
        {
            self.split = Some(split.replace(active, id));
        }
        self.active = Some(id);
        self.last_shown.insert(item, id);
        self.revision += 1;
        Shown::Here
    }

    /// Take out every Session that `matches`, keeping the others in order. A split one of
    /// them was in is forgotten. If the shown one goes, nothing is shown, and `show` says what
    /// to show next: the other half of its split, or else the tab next to it.
    pub fn remove_where(&mut self, matches: impl Fn(&Entry<P>) -> bool) -> Removed<P> {
        // The shown item's tab order, worked out while the shown Session is still in it.
        let order = self.active_entry().map(|shown| self.tab_order(&shown.item)).unwrap_or_default();
        let (entries, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.entries).into_iter().partition(|s| matches(s));
        self.entries = kept;
        self.last_shown.retain(|_, id| !entries.iter().any(|s| s.id == *id));
        let split = self.split;
        if split.is_some_and(|split| entries.iter().any(|s| split.contains(s.id))) {
            self.split = None;
        }
        let shown = self.active.and_then(|active| entries.iter().find(|s| s.id == active));
        let show = shown.and_then(|shown| self.next_to_show(shown.id, &shown.item, split.and_then(|s| s.other(shown.id)), &order));
        if shown.is_some() {
            self.active = None;
        }
        self.revision += 1;
        Removed { entries, show }
    }

    /// What the main window shows once `id` leaves it: the other half of its split if that is
    /// still open, or else the open tab after it in `order` (its item's tab order, with `id`
    /// still in it), or the one before, that isn't in a window of its own.
    fn next_to_show(&self, id: usize, item: &ItemKey, split_partner: Option<usize>, order: &[usize]) -> Option<usize> {
        let usable = |other: usize| other != id && self.get(other).is_some_and(|s| !s.own_window);
        let (before, after) = match order.iter().position(|&o| o == id) {
            Some(pos) => (&order[..pos], &order[pos + 1..]),
            None => (&order[..0], order),
        };
        split_partner
            .filter(|&partner| partner != id && self.contains(partner))
            .or_else(|| after.iter().copied().find(|&o| usable(o)))
            .or_else(|| before.iter().rev().copied().find(|&o| usable(o)))
            .or_else(|| self.of(item).find(|s| usable(s.id)).map(|s| s.id))
    }

    /// An item's open Sessions in tab order.
    fn tab_order(&self, item: &ItemKey) -> Vec<usize> {
        self.tabs_of(item, &[]).iter().filter_map(|tab| tab.session()).collect()
    }

    /// Copy a view's status in. Returns whether it changed.
    pub fn set_status(&mut self, id: usize, status: Status) -> bool {
        let Some(entry) = self.get_mut(id) else { return false };
        let changed = entry.status != status;
        match status {
            Status::Connecting => entry.reached = false,
            Status::Connected => entry.reached = true,
            Status::Disconnected(_) => {}
        }
        entry.status = status;
        changed
    }

    pub fn set_busy(&mut self, id: usize, busy: bool) {
        if let Some(entry) = self.get_mut(id) {
            entry.busy = busy;
        }
    }

    /// An item's Sessions are labeled after its new name: a Saved Serial Port renamed.
    pub fn relabel(&mut self, item: &ItemKey, base_label: &str) {
        for entry in self.entries.iter_mut().filter(|s| s.item == *item) {
            entry.label = session_label(&entry.kind, base_label, entry.number);
        }
        self.revision += 1;
    }

    /// Rename session…; `None` goes back to the shell's title.
    pub fn set_name(&mut self, id: usize, name: Option<SharedString>) {
        if let Some(entry) = self.get_mut(id) {
            entry.name = name;
        }
        self.revision += 1;
    }

    /// The remembered split, shown or not.
    pub fn split(&self) -> Option<Split> {
        self.split
    }

    /// The left pane's share of the split's width.
    pub fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// Move the divider between the two panes. Kept within `SPLIT_RATIO_LIMITS`.
    pub fn set_split_ratio(&mut self, ratio: f32) {
        let (min, max) = SPLIT_RATIO_LIMITS;
        if ratio.is_finite() {
            self.split_ratio = ratio.clamp(min, max);
        }
    }

    /// Set the split, `partner` being the Session that stays from what was shown. A split
    /// that only changes one side, or swaps them, keeps where the divider was; a new pair
    /// starts at halves.
    fn set_split(&mut self, split: Split, partner: usize) {
        if !self.split.is_some_and(|old| old.contains(partner)) {
            self.split_ratio = 0.5;
        }
        self.split = Some(split);
    }

    /// The split on screen: the remembered one, while one of its Sessions is shown.
    pub fn shown_split(&self) -> Option<Split> {
        let split = self.split?;
        self.active.filter(|&id| split.contains(id)).map(|_| split)
    }

    /// Whether a Session is in the remembered split, shown or not.
    pub fn in_split(&self, id: usize) -> bool {
        self.split.is_some_and(|split| split.contains(id))
    }

    /// Back to one Session: the shown one fills the terminal area again.
    pub fn close_split(&mut self) {
        self.split = None;
    }

    /// Forget the split once one of its Sessions leaves it. Returns the one left.
    fn leave_split(&mut self, id: usize) -> Option<usize> {
        let partner = self.split?.other(id)?;
        self.split = None;
        Some(partner)
    }

    /// What dropping `item` (or its `session`) on `side` would do, and the Session that stays
    /// on the other side, or `None` when it would change nothing (it is already there).
    fn placement(&self, item: &ItemKey, session: Option<usize>, side: Side) -> Option<(Placement, usize)> {
        let active = self.active?;
        let shown = self.shown_split();
        // The Session that stays on the other side.
        let other = shown.map_or(active, |s| s.at(side.opposite()));
        let here = shown.map(|s| s.at(side));
        let item_of = |id: usize| self.get(id).map(|s| &s.item);
        // Dragging the other half's Session (or its item) across swaps the two.
        if shown.is_some() && (session == Some(other) || (session.is_none() && item_of(other) == Some(item))) {
            return Some((Placement::Swap, other));
        }
        let placed = match session {
            Some(id) if id == other => return None,
            // A desktop in its own window: the split would show its placeholder.
            Some(id) if self.get(id).is_some_and(|s| s.own_window) => return None,
            Some(id) => Placement::Existing(id),
            // The item's Session last shown, unless that one stays on the other side: then
            // another of its Sessions, or a new one (two shells on one server).
            None => {
                // Not a desktop in its own window: the split would show its placeholder.
                let in_main = |id: usize| self.get(id).is_some_and(|s| !s.own_window);
                let last = self.last_shown(item).filter(|&id| id != other && item_of(id) == Some(item) && in_main(id));
                match last.or_else(|| self.of(item).map(|s| s.id).find(|&id| id != other && in_main(id))) {
                    Some(id) => Placement::Existing(id),
                    None => Placement::New,
                }
            }
        };
        if let Placement::Existing(id) = placed
            && Some(id) == here
        {
            return None;
        }
        Some((placed, other))
    }

    /// Whether dropping `item` (or its `session`) on `side` would change anything.
    pub fn can_place(&self, item: &ItemKey, session: Option<usize>, side: Side) -> bool {
        self.placement(item, session, side).is_some()
    }

    /// Put `item` (or its `session`) on `side` of the terminal area, beside what is shown.
    /// `None` when that changes nothing.
    pub fn place(&mut self, item: &ItemKey, session: Option<usize>, side: Side) -> Option<Placed> {
        let (placement, other) = self.placement(item, session, side)?;
        Some(match placement {
            Placement::Swap => {
                let split = self.shown_split()?;
                self.set_split(Split { left: split.right, right: split.left }, other);
                Placed::Show(other)
            }
            Placement::Existing(id) => {
                self.set_split(Split::new(side, id, other), other);
                Placed::Existing(id)
            }
            Placement::New => Placed::New(PendingSplit { item: item.clone(), partner: other, side }),
        })
    }

    /// The new Session about to be opened for a `Placed::New` goes into its split once it is
    /// added (after the Vault, if the Host needs it).
    pub fn wait_for_split(&mut self, pending: PendingSplit) {
        self.pending_split = Some(pending);
    }

    /// A Session was just added: put it in the split it was opened for.
    fn take_pending_split(&mut self, id: usize) {
        let Some(item) = self.get(id).map(|s| s.item.clone()) else { return };
        let Some(pending) = self.pending_split.take_if(|p| p.item == item) else { return };
        if self.contains(pending.partner) {
            self.set_split(Split::new(pending.side, id, pending.partner), pending.partner);
        }
    }

    /// An item's Sessions now belong to another: a Host moved to another Project, or a Local
    /// Shell renamed (`kind` is then the shell as now saved, to reconnect with). They stay
    /// open. Where `to` already has Sessions (a Host in both Projects), a moved one whose
    /// number is taken there gets the next free one, each kind counted on its own, and its
    /// label shows it. A main Session moved where its kind has one becomes another of it.
    pub fn move_item(&mut self, from: &ItemKey, to: &ItemKey, base_label: &str, kind: Option<SessionKind>) {
        let mut taken: HashMap<Protocol, HashSet<usize>> = HashMap::new();
        for s in self.of(to) {
            taken.entry(s.protocol()).or_default().insert(s.number);
        }
        if let Some(id) = self.last_shown.remove(from) {
            self.last_shown.entry(to.clone()).or_insert(id);
        }
        self.revision += 1;
        for entry in self.entries.iter_mut().filter(|s| s.item == *from) {
            entry.item = to.clone();
            if let Some(kind) = &kind {
                entry.kind = kind.clone();
            }
            let taken = taken.entry(entry.protocol()).or_default();
            if !taken.insert(entry.number) {
                entry.number = taken.iter().max().map_or(1, |n| n + 1);
                taken.insert(entry.number);
            }
            // A renamed shell's name, too.
            entry.label = session_label(&entry.kind, base_label, entry.number);
        }
    }

    /// A Remote Desktop moved into a window of its own. It leaves its split, it is no longer
    /// what its item's row returns to, and if the main window showed it, nothing is shown
    /// there; the result is what to show instead (see `next_to_show`).
    pub fn detach(&mut self, id: usize) -> Option<usize> {
        let split_partner = self.leave_split(id);
        let entry = self.get_mut(id)?;
        entry.own_window = true;
        let item = entry.item.clone();
        if self.last_shown.get(&item) == Some(&id) {
            self.last_shown.remove(&item);
        }
        if self.active != Some(id) {
            return None;
        }
        let order = self.tab_order(&item);
        self.active = None;
        self.revision += 1;
        self.next_to_show(id, &item, split_partner, &order)
    }

    /// A desktop's own window closed: it belongs to the main window again (not shown yet).
    pub fn reattach(&mut self, id: usize) {
        if let Some(entry) = self.get_mut(id) {
            entry.own_window = false;
        }
    }
}

/// "web01", "web01 #2", "web01 · Files", "web01 · Files 2", "core-sw · Telnet", "nas · FTP"
/// or "win-build · RDP": a Session's label, from its item's name and its number among the item's
/// Sessions of its kind.
fn session_label(kind: &SessionKind, base_label: &str, number: usize) -> SharedString {
    match kind {
        SessionKind::Desktop { protocol, .. } => format!("{base_label} · {}", protocol.label()).into(),
        SessionKind::Files { .. } if number == 1 => format!("{base_label} · Files").into(),
        SessionKind::Files { .. } => format!("{base_label} · Files {number}").into(),
        SessionKind::Telnet { .. } if number == 1 => format!("{base_label} · Telnet").into(),
        SessionKind::Telnet { .. } => format!("{base_label} · Telnet {number}").into(),
        SessionKind::Ftp { .. } if number == 1 => format!("{base_label} · FTP").into(),
        SessionKind::Ftp { .. } => format!("{base_label} · FTP {number}").into(),
        _ if number == 1 => base_label.to_string().into(),
        _ => format!("{base_label} #{number}").into(),
    }
}

/// Naming, the title bar's tabs and Ctrl+Tab.
impl<P> Sessions<P> {
    /// How notifications and split view name a Session: "web01", "web01 #2", "web01 #1" once
    /// the Host has another terminal, and the name it was given after a dot.
    pub fn display_name(&self, entry: &Entry<P>) -> SharedString {
        let terminal = entry.protocol() == Protocol::Ssh;
        let others = terminal && self.of(&entry.item).any(|s| s.id != entry.id && s.protocol() == Protocol::Ssh);
        let base = if entry.number == 1 && others { format!("{} #1", entry.label) } else { entry.label.to_string() };
        match &entry.name {
            Some(name) => format!("{base} · {name}").into(),
            None => base.into(),
        }
    }

    /// Printing output where it can't be seen: not shown in either pane. Output already
    /// visible needs no extra moving indicator.
    pub fn busy_out_of_sight(&self, entry: &Entry<P>) -> bool {
        entry.busy && Some(entry.id) != self.active && !self.shown_split().is_some_and(|split| split.contains(entry.id))
    }

    /// The main Session of a kind an item has open, if any.
    pub fn main_of(&self, item: &ItemKey, protocol: Protocol) -> Option<usize> {
        self.of(item).find(|s| s.protocol() == protocol && s.is_main()).map(|s| s.id)
    }

    /// An item's tabs in the title bar: for each kind in order, its main tab if the item
    /// `offers` that kind or has its main Session open, then the kind's other Sessions in the
    /// order they were opened.
    pub fn tabs_of(&self, item: &ItemKey, offers: &[Protocol]) -> Vec<Tab> {
        let mut tabs = vec![];
        for protocol in Protocol::ALL {
            let main = self.main_of(item, protocol);
            if main.is_some() || offers.contains(&protocol) {
                tabs.push(Tab::Main { protocol, session: main });
            }
            tabs.extend(self.of(item).filter(|s| s.protocol() == protocol && !s.is_main()).map(|s| Tab::Extra { protocol, session: s.id }));
        }
        tabs
    }

    /// What a tab says: the name the Session was given, else its kind ("Terminal", "Files",
    /// "RDP") or a Local Shell's name, with its number after the main one ("Terminal 2").
    pub fn tab_label(&self, item: &ItemKey, tab: Tab) -> SharedString {
        let entry = tab.session().and_then(|id| self.get(id));
        if let Some(name) = entry.and_then(|s| s.name.clone()) {
            return name;
        }
        let kind = match item {
            ItemKey::Shell { name, .. } => name.as_str(),
            ItemKey::Host { .. } => tab.protocol().session_label(),
            // Its port's or saved name, as it opened.
            ItemKey::Serial { .. } => entry.map_or("Serial", |s| s.label.as_ref()),
        };
        match entry.map(|s| s.number) {
            Some(number) if number > 1 => format!("{kind} {number}").into(),
            _ => kind.to_string().into(),
        }
    }

    /// The Session a click on an item's sidebar row shows: the one last shown for it, else
    /// one shown here rather than a desktop in its own window.
    pub fn item_session(&self, item: &ItemKey) -> Option<usize> {
        self.last_shown(item)
            .filter(|&id| self.contains(id))
            .or_else(|| self.of(item).find(|s| !s.own_window).map(|s| s.id))
            .or_else(|| self.of(item).next().map(|s| s.id))
    }

    /// Ctrl+Tab (`forward`) and Ctrl+Shift+Tab: the next of the shown item's open Sessions in
    /// tab order. A desktop in its own window isn't shown here: showing it only raises that
    /// window, so the cycle would stop on it.
    pub fn cycle(&self, tabs: &[Tab], forward: bool) -> Option<usize> {
        let order: Vec<usize> =
            tabs.iter().filter_map(|tab| tab.session()).filter(|&id| self.get(id).is_some_and(|s| !s.own_window)).collect();
        if order.is_empty() {
            return None;
        }
        let Some(pos) = self.active.and_then(|a| order.iter().position(|&id| id == a)) else {
            return if forward { order.first().copied() } else { order.last().copied() };
        };
        let next = if forward { (pos + 1) % order.len() } else { (pos + order.len() - 1) % order.len() };
        Some(order[next])
    }
}

/// Ending Sessions.
impl<P> Sessions<P> {
    /// What `request` comes to for a Session. Closing always closes; only Disconnect keeps the
    /// Session and its output.
    pub fn ending(&self, id: usize, request: EndRequest) -> Ending {
        let Some(entry) = self.get(id) else { return Ending::Nothing };
        let live = entry.is_live();
        let printing = live && entry.busy;
        match request {
            EndRequest::CloseNow => Ending::Remove,
            EndRequest::CloseByKey if live && entry.is_desktop() => Ending::Ask(Question::CloseDesktopByKey),
            EndRequest::Close | EndRequest::CloseByKey if printing => Ending::Ask(Question::CloseWhilePrinting),
            EndRequest::Close | EndRequest::CloseByKey => Ending::Remove,
            EndRequest::Disconnect if !live => Ending::Nothing,
            EndRequest::Disconnect if printing => Ending::Ask(Question::DisconnectWhilePrinting),
            EndRequest::Disconnect => Ending::Disconnect,
        }
    }

    /// Ending all of an item's Sessions: close them all in one go, live or dropped, rather
    /// than disconnecting the live ones first and leaving them to close again. Asks first if
    /// any is still printing output, unless `confirmed`.
    pub fn ending_all(&self, item: &ItemKey, confirmed: bool) -> EndingAll {
        let printing = self.of(item).filter(|s| s.is_live() && s.busy).count();
        if printing > 0 && !confirmed {
            return EndingAll::Ask { printing, count: self.of(item).count() };
        }
        EndingAll::Remove(self.of(item).map(|s| s.id).collect())
    }
}

/// Restore tabs on start.
impl<P> Sessions<P> {
    /// The terminals (SSH and Telnet) and Files and FTP Sessions open now, in the order they were opened, and which
    /// was shown. Remote Desktops aren't kept, nor Serial Sessions, whose cable may be gone
    /// by the next start (ADR 0021).
    pub fn tabs(&self) -> OpenTabs {
        let mut tabs = OpenTabs::default();
        for entry in &self.entries {
            let name = entry.name.as_ref().map(|n| n.to_string());
            let tab = match (&entry.kind, &entry.item) {
                (SessionKind::Ssh { .. }, ItemKey::Host { project, host }) => {
                    SavedTab::Host { project: project.clone(), host: host.clone(), name }
                }
                (SessionKind::Files { .. }, ItemKey::Host { project, host }) => {
                    SavedTab::Files { project: project.clone(), host: host.clone(), name }
                }
                (SessionKind::Telnet { .. }, ItemKey::Host { project, host }) => {
                    SavedTab::Telnet { project: project.clone(), host: host.clone(), name }
                }
                (SessionKind::Ftp { .. }, ItemKey::Host { project, host }) => {
                    SavedTab::Ftp { project: project.clone(), host: host.clone(), name }
                }
                (SessionKind::Local { .. }, ItemKey::Shell { project, name: shell }) => {
                    SavedTab::Shell { project: project.clone(), shell: shell.clone(), name }
                }
                _ => continue,
            };
            if self.active == Some(entry.id) {
                tabs.active = Some(tabs.tabs.len());
            }
            tabs.tabs.push(tab);
        }
        tabs
    }

    /// Goes up whenever `tabs` may have changed, so they are worked out again only then.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl<'a, P> IntoIterator for &'a Sessions<P> {
    type Item = &'a Entry<P>;
    type IntoIter = std::slice::Iter<'a, Entry<P>>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str) -> ItemKey {
        ItemKey::Host { project: "p".into(), host: name.into() }
    }

    fn ssh(host: &str) -> SessionKind {
        SessionKind::Ssh { host_id: host.into() }
    }

    fn rdp(host: &str) -> SessionKind {
        SessionKind::Desktop { host_id: host.into(), protocol: Protocol::Rdp }
    }

    fn open(sessions: &mut Sessions<()>, item: &ItemKey, kind: SessionKind) -> usize {
        sessions.add(item.clone(), kind, "web01", |_, _| ())
    }

    /// Close one Session, as × does.
    fn close(sessions: &mut Sessions<()>, id: usize) -> Removed<()> {
        sessions.remove_where(|s| s.id() == id)
    }

    /// Show `left` and `right` side by side, `left` active.
    fn split(sessions: &mut Sessions<()>, left: usize, right: usize) {
        sessions.activate(right);
        assert!(matches!(sessions.place(&sessions.get(left).unwrap().item().clone(), Some(left), Side::Left), Some(Placed::Existing(_))));
        sessions.activate(left);
        assert_eq!(sessions.shown_split(), Some(Split { left, right }));
    }

    fn label(sessions: &Sessions<()>, id: usize) -> String {
        sessions.get(id).unwrap().label().to_string()
    }

    #[test]
    fn a_second_terminal_of_an_item_is_numbered_in_its_label() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let first = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(label(&sessions, first), "web01");
        assert_eq!(label(&sessions, second), "web01 #2");
        assert_eq!(sessions.get(second).unwrap().number(), 2);
    }

    #[test]
    fn a_desktop_takes_no_terminal_number() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        open(&mut sessions, &web, ssh("web01"));
        let desktop = open(&mut sessions, &web, rdp("web01"));
        let terminal = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(label(&sessions, desktop), "web01 · RDP");
        assert_eq!(sessions.get(desktop).unwrap().number(), 1);
        assert_eq!(label(&sessions, terminal), "web01 #2");
    }

    #[test]
    fn a_number_is_not_given_again_while_the_item_has_terminals_open() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        close(&mut sessions, second);
        let third = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(label(&sessions, third), "web01 #3");
    }

    #[test]
    fn numbering_starts_over_once_an_item_has_no_terminals() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let first = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        close(&mut sessions, first);
        close(&mut sessions, second);
        let again = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(label(&sessions, again), "web01");
    }

    #[test]
    fn items_are_numbered_separately() {
        let mut sessions = Sessions::default();
        open(&mut sessions, &host("web01"), ssh("web01"));
        let other = open(&mut sessions, &host("db01"), ssh("db01"));
        assert_eq!(sessions.get(other).unwrap().number(), 1);
    }

    #[test]
    fn the_payload_is_built_with_the_sessions_id_and_label() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        sessions.add(web.clone(), ssh("web01"), "web01", |id, label| (id, label.to_string()));
        let id = sessions.add(web, ssh("web01"), "web01", |id, label| (id, label.to_string()));
        assert_eq!(sessions.get(id).unwrap().ui, (id, "web01 #2".to_string()));
    }

    #[test]
    fn a_session_knows_its_project_from_its_item() {
        let mut sessions = Sessions::default();
        let id = open(&mut sessions, &host("web01"), ssh("web01"));
        let shell = ItemKey::Shell { project: None, name: "pwsh".into() };
        let standalone = sessions.add(shell, SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        assert_eq!(sessions.get(id).unwrap().project_id(), Some("p"));
        assert_eq!(sessions.get(standalone).unwrap().project_id(), None);
    }

    #[test]
    fn a_new_session_is_connecting_and_live() {
        let mut sessions = Sessions::default();
        let id = open(&mut sessions, &host("web01"), ssh("web01"));
        let entry = sessions.get(id).unwrap();
        assert_eq!(entry.status(), &Status::Connecting);
        assert!(entry.is_live() && !entry.busy() && !entry.own_window() && entry.name().is_none());
    }

    #[test]
    fn set_status_says_whether_it_changed() {
        let mut sessions = Sessions::default();
        let id = open(&mut sessions, &host("web01"), ssh("web01"));
        assert!(sessions.set_status(id, Status::Connected));
        assert!(!sessions.set_status(id, Status::Connected));
        assert!(sessions.set_status(id, Status::Disconnected("gone".into())));
        assert!(!sessions.get(id).unwrap().is_live());
        assert!(!sessions.set_status(99, Status::Connected));
    }

    #[test]
    fn a_moved_host_keeps_its_numbers_where_they_are_free() {
        let mut sessions = Sessions::default();
        let (from, to) = (host("web01"), ItemKey::Host { project: "q".into(), host: "web01".into() });
        let first = open(&mut sessions, &from, ssh("web01"));
        let second = open(&mut sessions, &from, ssh("web01"));
        sessions.move_item(&from, &to, "web01", None);
        assert_eq!(sessions.of(&to).map(|s| s.id()).collect::<Vec<_>>(), vec![first, second]);
        assert_eq!(sessions.get(first).unwrap().project_id(), Some("q"));
        assert_eq!(label(&sessions, second), "web01 #2");
        assert_eq!(sessions.of(&from).count(), 0);
    }

    #[test]
    fn a_host_moved_where_it_is_open_takes_the_next_free_numbers() {
        let mut sessions = Sessions::default();
        let (from, to) = (host("web01"), ItemKey::Host { project: "q".into(), host: "web01".into() });
        open(&mut sessions, &to, ssh("web01"));
        open(&mut sessions, &to, rdp("web01"));
        let terminal = open(&mut sessions, &from, ssh("web01"));
        let desktop = open(&mut sessions, &from, rdp("web01"));
        sessions.move_item(&from, &to, "web01", None);
        assert_eq!(sessions.get(terminal).unwrap().number(), 2);
        assert_eq!(label(&sessions, terminal), "web01 #2");
        // A desktop's label names its protocol, not a number.
        assert_eq!(sessions.get(desktop).unwrap().number(), 2);
        assert_eq!(label(&sessions, desktop), "web01 · RDP");
    }

    #[test]
    fn a_renamed_shells_sessions_follow_it_with_the_shell_as_saved() {
        let mut sessions = Sessions::default();
        let (old, new) = (ItemKey::Shell { project: None, name: "pwsh".into() }, ItemKey::Shell { project: None, name: "PowerShell".into() });
        let id = sessions.add(old.clone(), SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        let renamed = crate::model::LocalShell { name: "PowerShell".into(), ..Default::default() };
        sessions.move_item(&old, &new, "PowerShell", Some(SessionKind::Local { shell: renamed }));
        let entry = sessions.get(id).unwrap();
        assert_eq!(entry.item(), &new);
        assert!(matches!(entry.kind(), SessionKind::Local { shell } if shell.name == "PowerShell"));
    }

    #[test]
    fn a_session_in_its_own_window_says_so() {
        let mut sessions = Sessions::default();
        let id = open(&mut sessions, &host("web01"), rdp("web01"));
        sessions.detach(id);
        assert!(sessions.get(id).unwrap().own_window());
        sessions.reattach(id);
        assert!(!sessions.get(id).unwrap().own_window());
    }

    #[test]
    fn showing_a_session_remembers_it_for_its_item() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let first = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(sessions.activate(second), Shown::Here);
        assert_eq!(sessions.activate(first), Shown::Here);
        assert_eq!(sessions.active(), Some(first));
        assert_eq!(sessions.active_entry().map(|s| s.id()), Some(first));
        assert_eq!(sessions.last_shown(&web), Some(first));
    }

    #[test]
    fn a_desktop_in_its_own_window_is_raised_not_shown() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let desktop = open(&mut sessions, &web, rdp("web01"));
        sessions.activate(terminal);
        sessions.detach(desktop);
        assert_eq!(sessions.activate(desktop), Shown::InOwnWindow);
        assert_eq!(sessions.active(), Some(terminal));
        assert_eq!(sessions.activate(99), Shown::Gone);
        assert_eq!(sessions.active(), Some(terminal));
    }

    #[test]
    fn closing_the_shown_session_shows_its_split_partner() {
        let mut sessions = Sessions::default();
        let web = open(&mut sessions, &host("web01"), ssh("web01"));
        open(&mut sessions, &host("web01"), ssh("web01"));
        let db = open(&mut sessions, &host("db01"), ssh("db01"));
        split(&mut sessions, web, db);
        let removed = close(&mut sessions, web);
        assert_eq!(removed.entries.iter().map(|s| s.id()).collect::<Vec<_>>(), vec![web]);
        assert_eq!(removed.show, Some(db));
        assert_eq!(sessions.active(), None);
    }

    #[test]
    fn closing_the_shown_session_outside_a_split_shows_another_of_its_item_in_this_window() {
        let mut sessions = Sessions::default();
        let item = host("web01");
        let desktop = open(&mut sessions, &item, rdp("web01"));
        let first = open(&mut sessions, &item, ssh("web01"));
        let second = open(&mut sessions, &item, ssh("web01"));
        open(&mut sessions, &host("db01"), ssh("db01"));
        sessions.detach(desktop);
        sessions.activate(first);
        assert_eq!(close(&mut sessions, first).show, Some(second));
    }

    #[test]
    fn closing_the_last_session_of_an_item_shows_nothing() {
        let mut sessions = Sessions::default();
        let web = open(&mut sessions, &host("web01"), ssh("web01"));
        open(&mut sessions, &host("db01"), ssh("db01"));
        sessions.activate(web);
        assert_eq!(close(&mut sessions, web).show, None);
        assert_eq!(sessions.active(), None);
    }

    #[test]
    fn closing_a_session_that_is_not_shown_leaves_the_shown_one() {
        let mut sessions = Sessions::default();
        let item = host("web01");
        let first = open(&mut sessions, &item, ssh("web01"));
        let second = open(&mut sessions, &item, ssh("web01"));
        sessions.activate(second);
        sessions.activate(first);
        let removed = close(&mut sessions, second);
        assert_eq!(removed.show, None);
        assert_eq!(sessions.active(), Some(first));
        assert_eq!(sessions.last_shown(&item), Some(first));
    }

    #[test]
    fn a_closed_session_is_no_longer_what_its_item_returns_to() {
        let mut sessions = Sessions::default();
        let item = host("web01");
        let first = open(&mut sessions, &item, ssh("web01"));
        let other = open(&mut sessions, &host("db01"), ssh("db01"));
        sessions.activate(first);
        sessions.activate(other);
        close(&mut sessions, first);
        assert_eq!(sessions.last_shown(&item), None);
    }

    #[test]
    fn deleting_both_halves_of_a_split_shows_nothing() {
        let mut sessions = Sessions::default();
        let a = open(&mut sessions, &host("a"), ssh("a"));
        let b = open(&mut sessions, &host("b"), ssh("b"));
        let kept = open(&mut sessions, &ItemKey::Host { project: "q".into(), host: "c".into() }, ssh("c"));
        split(&mut sessions, a, b);
        let removed = sessions.remove_where(|s| s.project_id() == Some("p"));
        assert_eq!(removed.entries.len(), 2);
        assert_eq!(removed.show, None);
        assert_eq!(sessions.iter().map(|s| s.id()).collect::<Vec<_>>(), vec![kept]);
    }

    #[test]
    fn detaching_the_shown_desktop_shows_its_split_partner_or_its_items_terminal() {
        let mut sessions = Sessions::default();
        let item = host("web01");
        let terminal = open(&mut sessions, &item, ssh("web01"));
        let desktop = open(&mut sessions, &item, rdp("web01"));
        let db = open(&mut sessions, &host("db01"), ssh("db01"));
        split(&mut sessions, desktop, db);
        assert_eq!(sessions.detach(desktop), Some(db));
        assert_eq!(sessions.shown_split(), None);
        assert_eq!(sessions.active(), None);
        assert_eq!(sessions.last_shown(&item), None);
        sessions.reattach(desktop);
        sessions.activate(desktop);
        assert_eq!(sessions.detach(desktop), Some(terminal));
    }

    #[test]
    fn detaching_a_desktop_that_is_not_shown_leaves_the_shown_session() {
        let mut sessions = Sessions::default();
        let item = host("web01");
        let terminal = open(&mut sessions, &item, ssh("web01"));
        let desktop = open(&mut sessions, &item, rdp("web01"));
        sessions.activate(desktop);
        sessions.activate(terminal);
        assert_eq!(sessions.detach(desktop), None);
        assert_eq!(sessions.active(), Some(terminal));
        assert_eq!(sessions.last_shown(&item), Some(terminal));
    }

    #[test]
    fn a_moved_item_keeps_what_it_returns_to_unless_the_target_has_its_own() {
        let mut sessions = Sessions::default();
        let (from, to) = (host("web01"), ItemKey::Host { project: "q".into(), host: "web01".into() });
        let moved = open(&mut sessions, &from, ssh("web01"));
        sessions.activate(moved);
        sessions.move_item(&from, &to, "web01", None);
        assert_eq!(sessions.last_shown(&to), Some(moved));
        assert_eq!(sessions.last_shown(&from), None);

        let there = open(&mut sessions, &from, ssh("web01"));
        sessions.activate(there);
        sessions.activate(moved);
        sessions.move_item(&from, &to, "web01", None);
        assert_eq!(sessions.last_shown(&to), Some(moved));
    }

    #[test]
    fn a_split_knows_its_sides() {
        let split = Split::new(Side::Left, 7, 3);
        assert_eq!(split, Split { left: 7, right: 3 });
        assert_eq!(Split::new(Side::Right, 7, 3), Split { left: 3, right: 7 });
        assert_eq!(split.at(Side::Right), 3);
        assert_eq!(split.other(7), Some(3));
        assert_eq!(split.other(3), Some(7));
        assert_eq!(split.other(9), None);
        assert!(split.contains(3) && !split.contains(9));
    }

    #[test]
    fn nothing_is_placed_in_a_split_while_nothing_is_shown() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        open(&mut sessions, &web, ssh("web01"));
        assert!(!sessions.can_place(&web, None, Side::Right));
        assert!(sessions.place(&web, None, Side::Right).is_none());
    }

    #[test]
    fn an_item_dropped_beside_the_shown_session_brings_its_last_shown_session() {
        let mut sessions = Sessions::default();
        let (web, db) = (host("web01"), host("db01"));
        let first = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        let shown = open(&mut sessions, &db, ssh("db01"));
        sessions.activate(second);
        sessions.activate(first);
        sessions.activate(shown);
        assert!(matches!(sessions.place(&web, None, Side::Right), Some(Placed::Existing(id)) if id == first));
        assert_eq!(sessions.split, Some(Split { left: shown, right: first }));
    }

    #[test]
    fn the_shown_item_dropped_beside_itself_opens_another_session_into_the_split() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let shown = open(&mut sessions, &web, ssh("web01"));
        sessions.activate(shown);
        let Some(Placed::New(pending)) = sessions.place(&web, None, Side::Left) else { panic!("expected a new Session") };
        assert_eq!(sessions.shown_split(), None);
        sessions.wait_for_split(pending);
        let new = open(&mut sessions, &web, ssh("web01"));
        sessions.activate(new);
        assert_eq!(sessions.shown_split(), Some(Split { left: new, right: shown }));
    }

    #[test]
    fn a_desktop_in_its_own_window_is_not_brought_into_a_split() {
        let mut sessions = Sessions::default();
        let (web, db) = (host("web01"), host("db01"));
        let desktop = open(&mut sessions, &web, rdp("web01"));
        let shown = open(&mut sessions, &db, ssh("db01"));
        sessions.detach(desktop);
        sessions.activate(shown);
        assert!(matches!(sessions.place(&web, None, Side::Right), Some(Placed::New(_))));
    }

    #[test]
    fn a_pending_split_whose_partner_closed_is_dropped() {
        let mut sessions = Sessions::default();
        let (web, db) = (host("web01"), host("db01"));
        let shown = open(&mut sessions, &db, ssh("db01"));
        sessions.activate(shown);
        let Some(Placed::New(pending)) = sessions.place(&web, None, Side::Right) else { panic!("expected a new Session") };
        sessions.wait_for_split(pending);
        close(&mut sessions, shown);
        let new = open(&mut sessions, &web, ssh("web01"));
        assert!(!sessions.in_split(new));
        assert!(sessions.pending_split.is_none());
    }

    #[test]
    fn the_other_halfs_item_dropped_across_swaps_the_sides() {
        let mut sessions = Sessions::default();
        let (web, db) = (host("web01"), host("db01"));
        let left = open(&mut sessions, &web, ssh("web01"));
        let right = open(&mut sessions, &db, ssh("db01"));
        split(&mut sessions, left, right);
        assert!(matches!(sessions.place(&db, None, Side::Left), Some(Placed::Show(id)) if id == right));
        assert_eq!(sessions.split, Some(Split { left: right, right: left }));
    }

    #[test]
    fn a_session_dropped_where_it_already_is_changes_nothing() {
        let mut sessions = Sessions::default();
        let left = open(&mut sessions, &host("web01"), ssh("web01"));
        let right = open(&mut sessions, &host("db01"), ssh("db01"));
        split(&mut sessions, left, right);
        assert!(!sessions.can_place(&host("db01"), Some(right), Side::Right));
        assert!(!sessions.can_place(&host("web01"), Some(left), Side::Left));
        // Across, it trades places with the other half instead.
        assert!(sessions.can_place(&host("web01"), Some(left), Side::Right));
    }

    #[test]
    fn a_split_comes_back_when_either_half_is_shown_again() {
        let mut sessions = Sessions::default();
        let left = open(&mut sessions, &host("web01"), ssh("web01"));
        let right = open(&mut sessions, &host("db01"), ssh("db01"));
        let other = open(&mut sessions, &host("app01"), ssh("app01"));
        split(&mut sessions, left, right);
        sessions.activate(other);
        assert_eq!(sessions.shown_split(), None);
        assert!(sessions.in_split(left));
        sessions.activate(right);
        assert_eq!(sessions.shown_split(), Some(Split { left, right }));
    }

    #[test]
    fn another_session_of_the_focused_panes_item_takes_that_pane() {
        let mut sessions = Sessions::default();
        let (web, db) = (host("web01"), host("db01"));
        let left = open(&mut sessions, &web, ssh("web01"));
        let right = open(&mut sessions, &db, ssh("db01"));
        let files = open(&mut sessions, &web, SessionKind::Files { host_id: "web01".into() });
        split(&mut sessions, left, right);
        // The left pane's tabs: its Files tab shows there, and the split stays.
        sessions.activate(files);
        assert_eq!(sessions.shown_split(), Some(Split { left: files, right }));
        assert_eq!(sessions.active(), Some(files));
        // The terminal it replaced is a tab of its own again, and comes back to that pane.
        sessions.activate(left);
        assert_eq!(sessions.shown_split(), Some(Split { left, right }));
    }

    #[test]
    fn a_session_of_the_focused_panes_item_in_the_other_pane_is_focused_there() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let files = open(&mut sessions, &web, SessionKind::Files { host_id: "web01".into() });
        split(&mut sessions, terminal, files);
        sessions.activate(files);
        assert_eq!(sessions.shown_split(), Some(Split { left: terminal, right: files }));
        assert_eq!(sessions.active(), Some(files));
    }

    #[test]
    fn a_new_session_of_the_focused_panes_item_opens_in_that_pane() {
        let mut sessions = Sessions::default();
        let (web, db) = (host("web01"), host("db01"));
        let left = open(&mut sessions, &web, ssh("web01"));
        let right = open(&mut sessions, &db, ssh("db01"));
        split(&mut sessions, left, right);
        sessions.activate(right);
        let another = open(&mut sessions, &db, ssh("db01"));
        sessions.activate(another);
        assert_eq!(sessions.shown_split(), Some(Split { left, right: another }));
    }

    #[test]
    fn closing_half_of_a_split_that_is_not_shown_forgets_the_split() {
        let mut sessions = Sessions::default();
        let left = open(&mut sessions, &host("web01"), ssh("web01"));
        let right = open(&mut sessions, &host("db01"), ssh("db01"));
        let other = open(&mut sessions, &host("app01"), ssh("app01"));
        split(&mut sessions, left, right);
        sessions.activate(other);
        assert_eq!(close(&mut sessions, left).show, None);
        assert!(!sessions.in_split(right));
        assert_eq!(sessions.active(), Some(other));
    }

    #[test]
    fn the_divider_stays_while_one_side_changes_or_the_sides_swap() {
        let mut sessions = Sessions::default();
        let (web, db, app) = (host("web01"), host("db01"), host("app01"));
        let left = open(&mut sessions, &web, ssh("web01"));
        let right = open(&mut sessions, &db, ssh("db01"));
        let third = open(&mut sessions, &app, ssh("app01"));
        split(&mut sessions, left, right);
        assert_eq!(sessions.split_ratio(), 0.5);
        sessions.set_split_ratio(0.7);
        // Another Session dropped on the right replaces db01; web01 stays on the left.
        assert!(sessions.place(&app, Some(third), Side::Right).is_some());
        assert_eq!(sessions.split(), Some(Split { left, right: third }));
        assert_eq!(sessions.split_ratio(), 0.7);
        assert!(matches!(sessions.place(&app, None, Side::Left), Some(Placed::Show(_))));
        assert_eq!(sessions.split_ratio(), 0.7);
    }

    #[test]
    fn a_new_pair_starts_at_halves() {
        let mut sessions = Sessions::default();
        let (web, db, app) = (host("web01"), host("db01"), host("app01"));
        let left = open(&mut sessions, &web, ssh("web01"));
        let right = open(&mut sessions, &db, ssh("db01"));
        let other = open(&mut sessions, &app, ssh("app01"));
        split(&mut sessions, left, right);
        sessions.set_split_ratio(0.3);
        // From a Session outside the remembered split: a split of its own.
        sessions.activate(other);
        assert!(sessions.place(&web, Some(left), Side::Left).is_some());
        assert_eq!(sessions.split(), Some(Split { left, right: other }));
        assert_eq!(sessions.split_ratio(), 0.5);
    }

    #[test]
    fn the_divider_keeps_each_pane_a_share_of_the_width() {
        let mut sessions = Sessions::<()>::default();
        let (min, max) = SPLIT_RATIO_LIMITS;
        sessions.set_split_ratio(0.0);
        assert_eq!(sessions.split_ratio(), min);
        sessions.set_split_ratio(1.0);
        assert_eq!(sessions.split_ratio(), max);
        sessions.set_split_ratio(f32::NAN);
        assert_eq!(sessions.split_ratio(), max);
    }

    #[test]
    fn closing_the_split_keeps_the_shown_session() {
        let mut sessions = Sessions::default();
        let left = open(&mut sessions, &host("web01"), ssh("web01"));
        let right = open(&mut sessions, &host("db01"), ssh("db01"));
        split(&mut sessions, left, right);
        sessions.close_split();
        assert_eq!(sessions.shown_split(), None);
        assert_eq!(sessions.active(), Some(left));
    }

    /// A Session of `kind` that is live (or not) and printing output (or not).
    fn session_in(sessions: &mut Sessions<()>, kind: SessionKind, live: bool, printing: bool) -> usize {
        let item = host("web01");
        let id = open(sessions, &item, kind);
        sessions.set_status(id, if live { Status::Connected } else { Status::Disconnected("gone".into()) });
        sessions.set_busy(id, printing);
        id
    }

    #[test]
    fn what_ending_a_session_comes_to() {
        use EndRequest::*;
        use Ending::{Ask, Disconnect as Disc, Nothing, Remove};
        use Question::*;
        #[rustfmt::skip]
        let cases = [
            // request, desktop, live, printing → ending
            (Close, false, true, false, Remove),
            (Close, false, true, true, Ask(CloseWhilePrinting)),
            (Close, false, false, false, Remove),
            (Close, true, true, false, Remove),
            (CloseByKey, true, true, false, Ask(CloseDesktopByKey)),
            (CloseByKey, true, false, false, Remove),
            (CloseByKey, false, true, true, Ask(CloseWhilePrinting)),
            (CloseByKey, false, true, false, Remove),
            (CloseNow, false, true, true, Remove),
            (CloseNow, true, true, false, Remove),
            (CloseNow, false, false, false, Remove),
            (Disconnect, false, true, false, Disc),
            (Disconnect, false, true, true, Ask(DisconnectWhilePrinting)),
            (Disconnect, false, false, false, Nothing),
            (Disconnect, true, true, false, Disc),
        ];
        for (request, desktop, live, printing, expected) in cases {
            let mut sessions = Sessions::default();
            let kind = if desktop { rdp("web01") } else { ssh("web01") };
            let id = session_in(&mut sessions, kind, live, printing);
            assert_eq!(sessions.ending(id, request), expected, "{request:?}, desktop {desktop}, live {live}, printing {printing}");
        }
        assert_eq!(Sessions::<()>::default().ending(1, Close), Nothing);
    }

    #[test]
    fn ending_all_of_an_items_sessions_closes_live_and_dropped_ones_at_once() {
        let mut sessions = Sessions::default();
        let live = session_in(&mut sessions, ssh("web01"), true, false);
        let dropped = session_in(&mut sessions, ssh("web01"), false, false);
        let item = host("web01");
        assert_eq!(sessions.ending_all(&item, false), EndingAll::Remove(vec![live, dropped]));
    }

    #[test]
    fn ending_all_asks_first_while_any_is_printing_unless_confirmed() {
        let mut sessions = Sessions::default();
        let printing = session_in(&mut sessions, ssh("web01"), true, true);
        let quiet = session_in(&mut sessions, ssh("web01"), true, false);
        let dropped = session_in(&mut sessions, ssh("web01"), false, false);
        let item = host("web01");
        assert_eq!(sessions.ending_all(&item, false), EndingAll::Ask { printing: 1, count: 3 });
        assert_eq!(sessions.ending_all(&item, true), EndingAll::Remove(vec![printing, quiet, dropped]));
    }

    #[test]
    fn a_hosts_first_terminal_is_called_number_one_once_it_has_another() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let first = open(&mut sessions, &web, ssh("web01"));
        let desktop = open(&mut sessions, &web, rdp("web01"));
        let name = |sessions: &Sessions<()>, id| sessions.display_name(sessions.get(id).unwrap()).to_string();
        assert_eq!(name(&sessions, first), "web01");
        let second = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(name(&sessions, first), "web01 #1");
        assert_eq!(name(&sessions, second), "web01 #2");
        assert_eq!(name(&sessions, desktop), "web01 · RDP");
        sessions.set_name(second, Some("logs".into()));
        assert_eq!(name(&sessions, second), "web01 #2 · logs");
    }

    #[test]
    fn output_printing_in_either_pane_is_in_sight() {
        let mut sessions = Sessions::default();
        let left = open(&mut sessions, &host("web01"), ssh("web01"));
        let right = open(&mut sessions, &host("db01"), ssh("db01"));
        let hidden = open(&mut sessions, &host("app01"), ssh("app01"));
        for id in [left, right, hidden] {
            sessions.set_busy(id, true);
        }
        split(&mut sessions, left, right);
        let out_of_sight = |sessions: &Sessions<()>, id| sessions.busy_out_of_sight(sessions.get(id).unwrap());
        assert!(!out_of_sight(&sessions, left) && !out_of_sight(&sessions, right));
        assert!(out_of_sight(&sessions, hidden));
    }

    #[test]
    fn a_session_failed_when_it_ends_before_connecting() {
        let mut sessions = Sessions::default();
        let id = open(&mut sessions, &host("web01"), ssh("web01"));
        let failed = |sessions: &Sessions<()>| sessions.get(id).unwrap().failed();
        sessions.set_status(id, Status::Disconnected("Timed out connecting to 10.0.0.1:22".into()));
        assert!(failed(&sessions), "timed out before connecting");
        sessions.set_status(id, Status::Connecting);
        assert!(!failed(&sessions), "trying again");
        sessions.set_status(id, Status::Connected);
        sessions.set_status(id, Status::Disconnected("Connection lost".into()));
        assert!(!failed(&sessions), "ended after it connected");
        sessions.set_status(id, Status::Connecting);
        sessions.set_status(id, Status::Disconnected(crate::session::CLOSED_BY_USER.into()));
        assert!(!failed(&sessions), "closed by the user while connecting");
    }

    #[test]
    fn clicking_an_items_row_prefers_a_session_shown_here_to_a_desktop_in_its_own_window() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let away = open(&mut sessions, &web, rdp("web01"));
        let here = open(&mut sessions, &web, SessionKind::Desktop { host_id: "web01".into(), protocol: crate::model::Protocol::Vnc });
        sessions.detach(away);
        assert_eq!(sessions.item_session(&web), Some(here));
    }

    fn files(host: &str) -> SessionKind {
        SessionKind::Files { host_id: host.into() }
    }

    #[test]
    fn each_kind_has_a_main_session_and_numbers_the_others() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let browse = open(&mut sessions, &web, files("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        let more = open(&mut sessions, &web, files("web01"));
        let number = |id| sessions.get(id).unwrap().number();
        assert_eq!([number(terminal), number(browse), number(second), number(more)], [1, 1, 2, 2]);
        assert!(sessions.get(terminal).unwrap().is_main() && !sessions.get(second).unwrap().is_main());
        assert_eq!(label(&sessions, browse), "web01 · Files");
        assert_eq!(label(&sessions, more), "web01 · Files 2");
        assert_eq!(sessions.main_of(&web, Protocol::Sftp), Some(browse));
    }

    #[test]
    fn a_kind_opened_again_after_its_main_closed_is_its_main_again() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let first = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        close(&mut sessions, first);
        assert_eq!(sessions.main_of(&web, Protocol::Ssh), None);
        let again = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(sessions.main_of(&web, Protocol::Ssh), Some(again));
        assert_eq!(label(&sessions, again), "web01");
        assert_eq!(sessions.get(second).unwrap().number(), 2);
        // The next other one doesn't take a number still in use.
        let third = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(sessions.get(third).unwrap().number(), 3);
    }

    #[test]
    fn an_items_tabs_are_its_kinds_in_order_each_followed_by_its_others() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let browse = open(&mut sessions, &web, files("web01"));
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        let offers = [Protocol::Ssh, Protocol::Sftp, Protocol::Rdp];
        assert_eq!(
            sessions.tabs_of(&web, &offers),
            vec![
                Tab::Main { protocol: Protocol::Ssh, session: Some(terminal) },
                Tab::Extra { protocol: Protocol::Ssh, session: second },
                Tab::Main { protocol: Protocol::Sftp, session: Some(browse) },
                Tab::Main { protocol: Protocol::Rdp, session: None },
            ]
        );
        // A kind the Host no longer offers keeps its tab while its main Session is open.
        assert_eq!(sessions.tabs_of(&web, &[Protocol::Rdp]).len(), 4);
        close(&mut sessions, browse);
        assert_eq!(sessions.tabs_of(&web, &[Protocol::Rdp]).len(), 3);
    }

    #[test]
    fn a_tab_is_named_by_its_kind_and_number_or_the_name_it_was_given() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        let tabs = sessions.tabs_of(&web, &[Protocol::Ssh, Protocol::Sftp]);
        let names: Vec<String> = tabs.iter().map(|tab| sessions.tab_label(&web, *tab).to_string()).collect();
        assert_eq!(names, ["Terminal", "Terminal 2", "Files"]);
        sessions.set_name(second, Some("logs".into()));
        assert_eq!(sessions.tab_label(&web, Tab::Extra { protocol: Protocol::Ssh, session: second }), "logs");
        let shell = ItemKey::Shell { project: None, name: "pwsh".into() };
        let local = sessions.add(shell.clone(), SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        let other = sessions.add(shell.clone(), SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        assert_eq!(sessions.tab_label(&shell, Tab::Main { protocol: Protocol::Ssh, session: Some(local) }), "pwsh");
        assert_eq!(sessions.tab_label(&shell, Tab::Extra { protocol: Protocol::Ssh, session: other }), "pwsh 2");
        assert_eq!(sessions.tab_label(&web, Tab::Main { protocol: Protocol::Ssh, session: Some(terminal) }), "Terminal");
    }

    #[test]
    fn clicking_an_items_row_shows_the_session_last_shown() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        assert_eq!(sessions.item_session(&web), Some(terminal), "nothing shown yet: its first");
        let desktop = open(&mut sessions, &web, rdp("web01"));
        sessions.activate(desktop);
        assert_eq!(sessions.item_session(&web), Some(desktop));
        sessions.activate(terminal);
        assert_eq!(sessions.item_session(&web), Some(terminal));
    }

    #[test]
    fn ctrl_tab_goes_through_the_items_open_tabs_and_skips_desktops_in_their_own_window() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let away = open(&mut sessions, &web, rdp("web01"));
        let browse = open(&mut sessions, &web, files("web01"));
        let terminal = open(&mut sessions, &web, ssh("web01"));
        sessions.detach(away);
        let tabs = sessions.tabs_of(&web, &[Protocol::Ssh, Protocol::Sftp, Protocol::Rdp, Protocol::Vnc]);
        assert_eq!(sessions.cycle(&tabs, true), Some(terminal), "nothing shown: from the first");
        sessions.activate(terminal);
        assert_eq!(sessions.cycle(&tabs, true), Some(browse));
        assert_eq!(sessions.cycle(&tabs, false), Some(browse));
        sessions.activate(browse);
        assert_eq!(sessions.cycle(&tabs, true), Some(terminal), "around, past the desktop in its own window");
        assert_eq!(Sessions::<()>::default().cycle(&[Tab::Main { protocol: Protocol::Ssh, session: None }], true), None);
    }

    #[test]
    fn a_main_session_moved_where_its_kind_has_one_becomes_another() {
        let mut sessions = Sessions::default();
        let (from, to) = (host("web01"), ItemKey::Host { project: "q".into(), host: "web01".into() });
        let there = open(&mut sessions, &to, files("web01"));
        let moved = open(&mut sessions, &from, files("web01"));
        sessions.move_item(&from, &to, "web01", None);
        assert_eq!(sessions.main_of(&to, Protocol::Sftp), Some(there));
        assert_eq!(sessions.get(moved).unwrap().number(), 2);
        assert_eq!(label(&sessions, moved), "web01 · Files 2");
    }

    #[test]
    fn closing_the_shown_tab_shows_the_tab_after_it_or_else_before_it() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let browse = open(&mut sessions, &web, files("web01"));
        let second = open(&mut sessions, &web, ssh("web01"));
        // Tabs: Terminal, Terminal 2, Files.
        sessions.activate(terminal);
        assert_eq!(close(&mut sessions, terminal).show, Some(second));
        sessions.activate(browse);
        assert_eq!(close(&mut sessions, browse).show, Some(second), "the last tab: the one before it");
    }

    #[test]
    fn a_desktop_in_its_own_window_dragged_by_its_tab_is_not_put_in_a_split() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let desktop = open(&mut sessions, &web, rdp("web01"));
        let shown = open(&mut sessions, &host("db01"), ssh("db01"));
        sessions.detach(desktop);
        sessions.activate(shown);
        assert!(!sessions.can_place(&web, Some(desktop), Side::Right));
    }

    #[test]
    fn ctrl_shift_tab_from_outside_the_tabs_starts_at_the_last() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let terminal = open(&mut sessions, &web, ssh("web01"));
        let browse = open(&mut sessions, &web, files("web01"));
        let tabs = sessions.tabs_of(&web, &[]);
        assert_eq!(sessions.cycle(&tabs, true), Some(terminal));
        assert_eq!(sessions.cycle(&tabs, false), Some(browse));
    }

    #[test]
    fn a_renamed_shells_sessions_take_its_new_name() {
        let mut sessions = Sessions::default();
        let (old, new) = (ItemKey::Shell { project: None, name: "pwsh".into() }, ItemKey::Shell { project: None, name: "PowerShell".into() });
        let first = sessions.add(old.clone(), SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        let second = sessions.add(old.clone(), SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        sessions.move_item(&old, &new, "PowerShell", None);
        assert_eq!(label(&sessions, first), "PowerShell");
        assert_eq!(label(&sessions, second), "PowerShell #2");
    }

    #[test]
    fn the_saved_tabs_keep_files_sessions() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        open(&mut sessions, &web, files("web01"));
        assert_eq!(sessions.tabs().tabs, vec![SavedTab::Files { project: "p".into(), host: "web01".into(), name: None }]);
    }

    #[test]
    fn the_saved_tabs_are_the_terminals_in_order_with_the_shown_one() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let shell = ItemKey::Shell { project: None, name: "pwsh".into() };
        open(&mut sessions, &web, ssh("web01"));
        open(&mut sessions, &web, rdp("web01"));
        let local = sessions.add(shell, SessionKind::Local { shell: Default::default() }, "pwsh", |_, _| ());
        sessions.set_name(local, Some("build".into()));
        sessions.activate(local);
        let tabs = sessions.tabs();
        assert_eq!(
            tabs.tabs,
            vec![
                SavedTab::Host { project: "p".into(), host: "web01".into(), name: None },
                SavedTab::Shell { project: None, shell: "pwsh".into(), name: Some("build".into()) },
            ]
        );
        assert_eq!(tabs.active, Some(1));
    }

    #[test]
    fn the_revision_goes_up_with_every_change_the_saved_tabs_record() {
        let mut sessions = Sessions::default();
        let web = host("web01");
        let mut last = sessions.revision();
        let mut changed = |sessions: &Sessions<()>| {
            let now = sessions.revision();
            let up = now > last;
            last = now;
            up
        };
        let id = open(&mut sessions, &web, ssh("web01"));
        assert!(changed(&sessions), "add");
        sessions.activate(id);
        assert!(changed(&sessions), "activate");
        sessions.set_name(id, Some("logs".into()));
        assert!(changed(&sessions), "rename");
        sessions.move_item(&web, &host("web02"), "web01", None);
        assert!(changed(&sessions), "move");
        close(&mut sessions, id);
        assert!(changed(&sessions), "remove");
        // Status and busy aren't saved.
        let other = open(&mut sessions, &web, ssh("web01"));
        changed(&sessions);
        sessions.set_status(other, Status::Connected);
        sessions.set_busy(other, true);
        assert!(!changed(&sessions));
    }

    #[test]
    fn removing_where_keeps_the_others_in_order() {
        let mut sessions = Sessions::default();
        let a = open(&mut sessions, &host("a"), ssh("a"));
        let b = open(&mut sessions, &host("b"), ssh("b"));
        let c = open(&mut sessions, &host("a"), ssh("a"));
        let d = open(&mut sessions, &host("c"), ssh("c"));
        let gone: Vec<usize> = sessions.remove_where(|s| s.item() == &host("a")).entries.iter().map(|s| s.id()).collect();
        assert_eq!(gone, vec![a, c]);
        assert_eq!(sessions.iter().map(|s| s.id()).collect::<Vec<_>>(), vec![b, d]);
    }
}
