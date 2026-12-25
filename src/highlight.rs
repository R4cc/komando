//! Highlighting: color text in terminal output that matches keyword rules.
//!
//! The file format is Tabby's highlight-set format, so sets can be moved between Tabby and
//! Komando unchanged: `{ "id", "name", "keywords": [ { "text", "isRegExp", ... } ] }`.
//! Komando stores all sets as a JSON array in `highlights.json`; export writes one set
//! object; import accepts a set object or an array of sets.
//!
//! Matching rules:
//! - Rules apply in order and the first rule to color a character wins, so put specific
//!   rules ("WARNING", "Active: inactive") before general ones ("WARN", "Active").
//! - Plain text matches anywhere in the line; `isRegExp` uses Rust regex syntax, which
//!   covers the common JavaScript syntax but not look-around or back-references. Rules that
//!   don't compile are skipped and reported.
//! - With `isMatchGroup`, only the capture group named in `matchGroup` (number or name) is
//!   colored.
//! - Matching is per screen row.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, bail};
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::util::iter::Searcher;
use regex_automata::util::primitives::{NonMaxUsize, PatternID};
use regex_automata::util::syntax;
use regex_automata::{Input, MatchKind, PatternSet, meta};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::{DataVersion, Unreadable, write_atomic, yes};

pub const FILE: &str = "highlights.json";
/// The newest layout of [`FILE`] this version reads and writes (see [`DataVersion`]). Saved as
/// `{"version": 1, "sets": [...]}`; files from before versions were written are a bare array
/// of sets, which counts as version 1.
pub const VERSION: DataVersion = 1;
const DEFAULT_SET: &str = include_str!("../assets/highlights/default.json");
/// Kept only to recognize saved, unedited copies when upgrading the bundled rules.
const LEGACY_DEFAULT_SET: &str = include_str!("../assets/highlights/legacy-default.json");
const MUTED_DEFAULT_SET: &str = include_str!("../assets/highlights/muted-default.json");
/// The bundled set before it colored "exited".
const VIVID_DEFAULT_SET: &str = include_str!("../assets/highlights/vivid-default.json");
/// The rule the current bundled set added last: a saved default set without it may be an
/// unedited copy of an earlier bundle.
const NEWEST_DEFAULT_RULE: &str = r"(?:^|[^=\w])(exited)\b";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HighlightSet {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub keywords: Vec<Keyword>,
    /// Fields Komando doesn't use are kept so export gives back what was imported.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keyword {
    pub text: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_reg_exp: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_case_sensitive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_match_group: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_group: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Keyword {
    pub fn is_regex(&self) -> bool {
        self.is_reg_exp.unwrap_or(false)
    }

    pub fn case_sensitive(&self) -> bool {
        self.is_case_sensitive.unwrap_or(false)
    }

    /// The foreground color this rule sets, if any. A color without an explicit
    /// `foreground` flag counts as on.
    pub fn fg(&self) -> Option<Rgb8> {
        if self.foreground.unwrap_or(self.foreground_color.is_some()) {
            self.foreground_color.as_deref().and_then(parse_hex)
        } else {
            None
        }
    }

    /// The custom background color this rule fills its match with, if it has one and the
    /// fill is on.
    pub fn bg(&self) -> Option<Rgb8> {
        match self.fill() {
            Fill::Color(c) => Some(c),
            _ => None,
        }
    }

    /// What the rule puts behind its match. Stored as Tabby does, `background` and
    /// `backgroundColor`: on with no color is a tint of the text color. Off keeps any color
    /// chosen, so turning the fill back on brings it back.
    pub fn fill(&self) -> Fill {
        if !self.background.unwrap_or(false) {
            return Fill::Off;
        }
        match self.background_color.as_deref().map(str::trim) {
            None | Some("") => Fill::Tint,
            Some(value) => parse_hex(value).map_or(Fill::Off, Fill::Color),
        }
    }

    /// How the rule draws its match on a dark or light terminal. Without a fill the text color
    /// is made readable on the terminal (`readable_on`). A tint is the text color's own hue,
    /// quiet, behind text lifted or deepened until it reads on it. A color of the user's own
    /// is kept as chosen, under the rule's text color if that reads on it (3:1), otherwise
    /// black or white: red on a red fill would hide the match it marks.
    pub fn display(&self, dark: bool) -> Style {
        let fg = self.fg();
        let bold = self.bold.unwrap_or(false);
        match self.fill() {
            Fill::Off => Style { fg: fg.map(|c| readable_on(c, dark)), bg: None, bold },
            Fill::Color(bg) => {
                let fg = fg.filter(|c| contrast(*c, bg) >= 3.0).unwrap_or_else(|| text_on(bg));
                Style { fg: Some(fg), bg: Some(bg), bold }
            }
            Fill::Tint => {
                let (bg, fg) = tint(fg, dark);
                Style { fg, bg: Some(bg), bold }
            }
        }
    }
}

/// What a Highlight Rule puts behind the text it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    Off,
    /// A quiet shade of the rule's text color (see `tint`).
    Tint,
    Color(Rgb8),
}

/// The colors of the bundled set, by what they mean there, offered first in the rule editor.
pub const SWATCHES: [(&str, &str); 6] = [
    ("#FF4D4F", "Failure"),
    ("#FFAA00", "Warning"),
    ("#87C999", "Success"),
    ("#87BFEA", "Information"),
    ("#B6A0D9", "Component"),
    ("#A6ADB9", "Quiet"),
];

/// A Highlight Rule as the rule editor in Settings → Highlight rules holds it: what the form shows,
/// before it is checked. `build` turns it into a rule or says what's wrong with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleDraft {
    pub text: String,
    pub regex: bool,
    pub case_sensitive: bool,
    /// Regex only: color just this capture group, by number or name. Empty colors the whole match.
    pub group: String,
    /// `#rgb` or `#rrggbb`; `None` (or empty) leaves the text color alone.
    pub foreground: Option<String>,
    /// Fill behind the match.
    pub fill: bool,
    /// The fill's color; `None` (or empty) tints it with the text color. Kept while the fill
    /// is off.
    pub background: Option<String>,
    pub bold: bool,
}

impl RuleDraft {
    pub fn from_keyword(kw: &Keyword) -> Self {
        let group = match (kw.is_regex() && kw.is_match_group.unwrap_or(false), kw.match_group.as_deref()) {
            (true, Some(g)) => g.trim().to_string(),
            _ => String::new(),
        };
        Self {
            text: kw.text.clone(),
            regex: kw.is_regex(),
            case_sensitive: kw.case_sensitive(),
            group,
            foreground: kw.fg().map(long_hex),
            fill: kw.fill() != Fill::Off,
            background: kw.background_color.as_deref().and_then(parse_hex).map(long_hex),
            bold: kw.bold.unwrap_or(false),
        }
    }

    /// The rule, or why it can't be one, in words for the form. `base` is the rule being
    /// edited: whether it is on, and the fields Komando doesn't show, carry over, and fields
    /// the edit didn't change are left exactly as they were.
    pub fn build(&self, base: Option<&Keyword>) -> std::result::Result<Keyword, String> {
        if self.text.trim().is_empty() {
            return Err("Enter the text or regular expression to match.".into());
        }
        let group = self.group.trim();
        let use_group = self.regex && !group.is_empty();
        if self.regex {
            let regex = regex::RegexBuilder::new(&self.text)
                .case_insensitive(!self.case_sensitive)
                .build()
                .map_err(|err| format!("This isn't a regular expression Komando can use: {}", first_line(&err.to_string())))?;
            let exists = match group.parse::<usize>() {
                _ if !use_group => true,
                Ok(index) => index < regex.captures_len(),
                Err(_) => regex.capture_names().flatten().any(|name| name == group),
            };
            if !exists {
                return Err(format!("The pattern has no group {group}. Number groups from 1, or name one with (?P<name>…)."));
            }
        }
        let color = |value: Option<&str>, what: &str| match value.map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => parse_hex(v).map(Some).ok_or_else(|| format!("{what} must be a hex color such as #FF4D4F.")),
        };
        let fg = color(self.foreground.as_deref(), "Text color")?;
        let bg = color(self.background.as_deref(), "Fill color")?;
        if fg.is_none() && !self.fill && !self.bold {
            return Err("Choose a text color, a fill or bold: without one the rule colors nothing.".into());
        }

        let mut kw = base.cloned().unwrap_or_else(|| Keyword {
            text: String::new(),
            enabled: true,
            is_reg_exp: Some(false),
            is_case_sensitive: Some(false),
            foreground: None,
            foreground_color: None,
            background: None,
            background_color: None,
            bold: None,
            is_match_group: None,
            match_group: None,
            extra: Map::new(),
        });
        // An unchanged flag keeps how it was written, including not at all.
        let keep = |old: Option<bool>, new: bool| if old.unwrap_or(false) == new { old } else { Some(new) };
        kw.text = self.text.clone();
        kw.is_reg_exp = keep(kw.is_reg_exp, self.regex);
        kw.is_case_sensitive = keep(kw.is_case_sensitive, self.case_sensitive);
        kw.bold = keep(kw.bold, self.bold);
        kw.is_match_group = keep(kw.is_match_group, use_group);
        if use_group && kw.match_group.as_deref().map(str::trim) != Some(group) {
            kw.match_group = Some(group.to_string());
        }
        if kw.fg() != fg {
            kw.foreground = Some(fg.is_some());
            if let Some(c) = fg {
                kw.foreground_color = Some(long_hex(c));
            }
        }
        kw.background = keep(kw.background, self.fill);
        // The color as stored unless it changed: an unreadable one (Tabby writes "0") stays.
        if kw.background_color.as_deref().and_then(parse_hex) != bg {
            kw.background_color = bg.map(long_hex);
        }
        // A JavaScript rule rewritten here is a plain or regex rule now.
        if kw.extra.get("isJS").and_then(Value::as_bool) == Some(true) {
            kw.extra.insert("isJS".into(), Value::Bool(false));
        }
        Ok(kw)
    }
}

/// An empty Highlight Set with a new id.
pub fn new_set(name: &str) -> HighlightSet {
    HighlightSet { id: uuid::Uuid::new_v4().to_string(), name: name.to_string(), keywords: vec![], extra: Map::new() }
}

/// `#RRGGBB`.
pub fn long_hex(c: Rgb8) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// `#rgb` or `#rrggbb`. Anything else (Tabby sometimes stores "0") means no color.
pub fn parse_hex(value: &str) -> Option<Rgb8> {
    let hex = value.trim().strip_prefix('#')?;
    let expand = |c: u8| c * 17;
    match hex.len() {
        3 => {
            let v = u16::from_str_radix(hex, 16).ok()?;
            Some(Rgb8 { r: expand(((v >> 8) & 0xf) as u8), g: expand(((v >> 4) & 0xf) as u8), b: expand((v & 0xf) as u8) })
        }
        6 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            Some(Rgb8 { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 })
        }
        _ => None,
    }
}

/// What a match does to the characters it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Option<Rgb8>,
    pub bg: Option<Rgb8>,
    pub bold: bool,
}

/// Bytes `start..end` of a line, colored by a highlight rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyledSpan {
    pub start: u32,
    pub end: u32,
    pub style: Style,
}

enum Group {
    Whole,
    Index(usize),
    Missing,
}

struct Rule {
    /// Built as `regex::Regex` builds one, but searched with a `meta::Cache` from the thread's
    /// `Scratch`, not the regex's own shared pool.
    regex: meta::Regex,
    group: Group,
    style: Style,
    display: [Style; 2],
    /// The keyword it was compiled from, when it came from a set.
    source: Option<RuleSource>,
}

/// Where a rule came from: keyword `index` of the set `set`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleSource {
    pub set: String,
    pub index: usize,
}

/// The rule that colors a spot of a line, and the text it colors there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleHit {
    pub source: RuleSource,
    pub matched: String,
}

/// The highlighter every terminal uses; replaced when rules change.
#[derive(Default)]
pub struct ActiveHighlights(pub std::sync::Arc<Highlighter>);

impl gpui::Global for ActiveHighlights {}

/// Compiled form of all enabled rules, shared by every terminal.
///
/// Searching needs scratch memory (regex caches, the set of matched rules, capture slots). It
/// is kept per thread and per highlighter (see `Scratch`), so a row is highlighted without
/// allocating and threads sharing one `Arc<Highlighter>` never wait on each other.
#[derive(Default)]
pub struct Highlighter {
    /// Which rules match a line at all, in one pass, as `regex::RegexSet` does. Only those
    /// rules then search the line for where they match.
    set: Option<meta::Regex>,
    rules: Vec<Rule>,
    /// Tells this highlighter's scratch apart from that of others, live or dropped. 0 (the
    /// default, with no rules) never searches.
    id: u64,
    /// Rules that could not be used, with the reason (shown in the Highlights panel).
    pub skipped: Vec<(String, String)>,
    /// Also color full-screen programs (the alternate screen). Off, vim and htop are left alone.
    pub full_screen: bool,
    /// Whether any active rule sets a background fill (in which case trailing spaces may be filled).
    has_bg: bool,
}

impl Highlighter {
    pub fn new<'a>(keywords: impl IntoIterator<Item = &'a Keyword>) -> Self {
        Self::compile(keywords.into_iter().map(|kw| (None, kw)), true)
    }

    /// `ascii_boundaries`: compile word boundaries as ASCII ones (see `ascii_word_boundaries`);
    /// off only in tests, to compare with the rules as written.
    fn compile<'a>(keywords: impl IntoIterator<Item = (Option<RuleSource>, &'a Keyword)>, ascii_boundaries: bool) -> Self {
        /// Per-rule compiled NFA/DFA memory caps so an untrusted highlight file cannot OOM Komando.
        const MAX_COMPILED_RULES: usize = 500;
        const PER_RULE_SIZE_LIMIT: usize = 512 * 1024;
        const PER_RULE_DFA_LIMIT: usize = 512 * 1024;

        let mut rules = Vec::new();
        let mut patterns = Vec::new();
        let mut skipped = Vec::new();
        for (source, kw) in keywords {
            if !kw.enabled || kw.text.is_empty() {
                continue;
            }
            if rules.len() >= MAX_COMPILED_RULES {
                skipped.push((kw.text.clone(), format!("More than {MAX_COMPILED_RULES} active rules")));
                continue;
            }
            if kw.extra.get("isJS").and_then(Value::as_bool) == Some(true) {
                skipped.push((kw.text.clone(), "JavaScript rules are not supported".into()));
                continue;
            }
            let style = Style { fg: kw.fg(), bg: kw.bg(), bold: kw.bold.unwrap_or(false) };
            if style.fg.is_none() && kw.fill() == Fill::Off && !style.bold {
                continue;
            }
            let pattern = match (kw.is_regex(), ascii_boundaries) {
                (true, true) => ascii_word_boundaries(&kw.text),
                (true, false) => kw.text.clone(),
                (false, _) => regex::escape(&kw.text),
            };
            // As `regex::RegexBuilder` with `size_limit` and `dfa_size_limit` builds it.
            let built = meta::Builder::new()
                .configure(
                    meta::Config::new()
                        .nfa_size_limit(Some(PER_RULE_SIZE_LIMIT))
                        .hybrid_cache_capacity(PER_RULE_DFA_LIMIT)
                        .match_kind(MatchKind::LeftmostFirst)
                        .utf8_empty(true),
                )
                .syntax(syntax::Config::new().case_insensitive(!kw.case_sensitive()).utf8(true))
                .build(&pattern);
            let regex = match built {
                Ok(regex) => regex,
                Err(err) => {
                    skipped.push((kw.text.clone(), first_line(&build_error(&err))));
                    continue;
                }
            };
            let group = match (kw.is_match_group.unwrap_or(false), kw.match_group.as_deref().map(str::trim)) {
                (true, Some(g)) if !g.is_empty() => match g.parse::<usize>() {
                    Ok(i) if i < regex.group_info().group_len(PatternID::ZERO) => Group::Index(i),
                    Ok(_) => Group::Missing,
                    Err(_) => regex
                        .group_info()
                        .pattern_names(PatternID::ZERO)
                        .enumerate()
                        .find_map(|(i, name)| (name == Some(g)).then_some(Group::Index(i)))
                        .unwrap_or(Group::Missing),
                },
                _ => Group::Whole,
            };
            let flags = if kw.case_sensitive() { "" } else { "(?i)" };
            patterns.push(format!("{flags}{pattern}"));
            let display = [false, true].map(|dark| kw.display(dark));
            rules.push(Rule { regex, group, style, display, source });
        }
        // Each pattern compiled on its own above; the combined set can still fail (size limit).
        // Without it nothing is highlighted, so drop the individual regexes and say why.
        // As `regex::RegexSet::new` builds it, with its default limits.
        let set = (!patterns.is_empty()).then(|| {
            meta::Builder::new()
                .configure(
                    meta::Config::new()
                        .nfa_size_limit(Some(10 * (1 << 20)))
                        .hybrid_cache_capacity(2 * (1 << 20))
                        .match_kind(MatchKind::All)
                        .utf8_empty(true)
                        .which_captures(WhichCaptures::None),
                )
                .syntax(syntax::Config::new().utf8(true))
                .build_many(&patterns)
                .map_err(Box::new)
        });
        let set = match set {
            Some(Ok(set)) => Some(set),
            Some(Err(err)) => {
                let err = build_error(&err);
                log::error!("highlight rules: {err}");
                skipped.push(("All rules".into(), format!("Highlighting is off: {}", first_line(&err))));
                rules.clear();
                None
            }
            None => None,
        };
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let has_bg = rules.iter().any(|r| r.display[0].bg.is_some() || r.display[1].bg.is_some());
        Self { set, rules, id, skipped, full_screen: false, has_bg }
    }

    pub fn from_sets(sets: &[HighlightSet], disabled_sets: &[String]) -> Self {
        let keywords = sets.iter().filter(|s| !disabled_sets.contains(&s.id)).flat_map(|s| {
            s.keywords.iter().enumerate().map(|(index, kw)| (Some(RuleSource { set: s.id.clone(), index }), kw))
        });
        Self::compile(keywords, true)
    }

    /// The rule whose color shows at byte `at` of `line` (the first one that covers it, as
    /// when painting), with the text it matched there. `None` when nothing colors it, or the
    /// rule came from no set.
    pub fn rule_at(&self, line: &str, at: usize) -> Option<RuleHit> {
        let set = self.set.as_ref()?;
        self.with_scratch(set, |scratch| {
            if !scratch.find_rules(set, line) {
                return None;
            }
            let Scratch { matched, caches, slots, .. } = scratch;
            for index in matched.iter().map(|id| id.as_usize()) {
                let rule = &self.rules[index];
                let cache = caches[index].get_or_insert_with(|| rule.regex.create_cache());
                let mut hit = None;
                rule.spans_until(cache, slots, line, |start, end| {
                    if (start..end).contains(&at) {
                        hit = Some(line[start..end].to_string());
                        return false;
                    }
                    start <= at
                });
                if let Some(matched) = hit {
                    return rule.source.clone().map(|source| RuleHit { source, matched });
                }
            }
            None
        })
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn has_background_rules(&self) -> bool {
        self.has_bg
    }

    /// One entry per byte of `line`: the style of the first rule that covers it.
    pub fn styles(&self, line: &str) -> Option<Vec<Option<Style>>> {
        let mut out = Vec::new();
        self.match_styles(line, |rule| rule.style, &mut out).then_some(out)
    }

    /// Sorted, non-overlapping spans of `line` colored by the rules, with unadjusted rule
    /// styles, into `out` (reused from line to line). False when no rule colors any byte.
    pub fn spans_into(&self, line: &str, out: &mut Vec<StyledSpan>) -> bool {
        self.match_spans(line, |rule| rule.style, out)
    }

    /// Colors adjusted once when rules compile, rather than for every matched character
    /// on every repaint. Rules with their own background retain their original colors.
    pub fn styles_for_background(&self, line: &str, dark: bool) -> Option<Vec<Option<Style>>> {
        let mut out = Vec::new();
        self.styles_for_background_into(line, dark, &mut out).then_some(out)
    }

    /// `styles_for_background` into `out`, a buffer reused from line to line. False when no
    /// rule matches, `out` then left as it was.
    pub fn styles_for_background_into(&self, line: &str, dark: bool, out: &mut Vec<Option<Style>>) -> bool {
        self.match_styles(line, |rule| rule.display[usize::from(dark)], out)
    }

    /// Sorted, non-overlapping spans of `line` with background-adjusted styles, into `out`
    /// (reused from line to line). False when no rule colors any byte.
    pub fn spans_for_background_into(&self, line: &str, dark: bool, out: &mut Vec<StyledSpan>) -> bool {
        self.match_spans(line, |rule| rule.display[usize::from(dark)], out)
    }

    fn match_styles(&self, line: &str, style: impl Fn(&Rule) -> Style, out: &mut Vec<Option<Style>>) -> bool {
        let Some(set) = self.set.as_ref() else { return false };
        self.with_scratch(set, |scratch| {
            if !scratch.find_rules(set, line) {
                return false;
            }
            out.clear();
            out.resize(line.len(), None);
            self.each_matched_rule(scratch, line, |rule, start, end| {
                let rule_style = style(rule);
                for slot in &mut out[start..end] {
                    if slot.is_none() {
                        *slot = Some(rule_style);
                    }
                }
            });
            true
        })
    }

    fn match_spans(&self, line: &str, style: impl Fn(&Rule) -> Style, out: &mut Vec<StyledSpan>) -> bool {
        let Some(set) = self.set.as_ref() else { return false };
        self.with_scratch(set, |scratch| {
            if !scratch.find_rules(set, line) {
                return false;
            }
            out.clear();
            self.each_matched_rule(scratch, line, |rule, start, end| add_span(out, start, end, style(rule)));
            !out.is_empty()
        })
    }

    /// Each stretch of `line` colored by each rule `find_rules` found, rule by rule in order.
    fn each_matched_rule(&self, scratch: &mut Scratch, line: &str, mut each: impl FnMut(&Rule, usize, usize)) {
        let Scratch { matched, caches, slots, .. } = scratch;
        for index in matched.iter().map(|id| id.as_usize()) {
            let rule = &self.rules[index];
            let cache = caches[index].get_or_insert_with(|| rule.regex.create_cache());
            rule.spans_until(cache, slots, line, |start, end| {
                each(rule, start, end);
                true
            });
        }
    }

    /// Run `f` with this thread's scratch for this highlighter, made on first use.
    fn with_scratch<R>(&self, set: &meta::Regex, f: impl FnOnce(&mut Scratch) -> R) -> R {
        /// Highlighters a thread keeps scratch for: the active one, plus one or two briefly
        /// alive beside it (a rule being edited, the one just replaced).
        const KEPT: usize = 4;
        thread_local! {
            static SCRATCH: RefCell<Vec<Scratch>> = const { RefCell::new(Vec::new()) };
        }
        let mut f = Some(f);
        let kept = SCRATCH.try_with(|kept| {
            let Ok(mut kept) = kept.try_borrow_mut() else { return None };
            let i = match kept.iter().position(|s| s.owner == self.id) {
                Some(i) => i,
                None => {
                    if kept.len() >= KEPT {
                        kept.remove(0);
                    }
                    kept.push(Scratch::new(self, set));
                    kept.len() - 1
                }
            };
            Some((f.take().unwrap())(&mut kept[i]))
        });
        match kept {
            Ok(Some(out)) => out,
            // Called while the thread's scratch is in use, or as the thread ends.
            _ => (f.take().unwrap())(&mut Scratch::new(self, set)),
        }
    }
}

/// What searching a line with one highlighter needs, reused from line to line.
struct Scratch {
    /// The highlighter's `id`.
    owner: u64,
    set_cache: meta::Cache,
    /// The rules that match the line being highlighted.
    matched: PatternSet,
    /// Per rule, made the first time the rule matches.
    caches: Vec<Option<meta::Cache>>,
    /// Capture group positions, for rules that color one group.
    slots: Vec<Option<NonMaxUsize>>,
}

impl Scratch {
    fn new(highlighter: &Highlighter, set: &meta::Regex) -> Self {
        Scratch {
            owner: highlighter.id,
            set_cache: set.create_cache(),
            matched: PatternSet::new(set.pattern_len()),
            caches: highlighter.rules.iter().map(|_| None).collect(),
            slots: Vec::new(),
        }
    }

    /// Record which rules match `line` into `matched`. False when none does.
    fn find_rules(&mut self, set: &meta::Regex, line: &str) -> bool {
        self.matched.clear();
        set.which_overlapping_matches_with(&mut self.set_cache, &Input::new(line), &mut self.matched);
        !self.matched.is_empty()
    }
}

/// The message `regex::Regex::new` gives for this error, so skipped rules read the same.
fn build_error(err: &meta::BuildError) -> String {
    match (err.size_limit(), err.syntax_error()) {
        (Some(limit), _) => format!("Compiled regex exceeds size limit of {limit} bytes."),
        (None, Some(syntax)) => syntax.to_string(),
        (None, None) => err.to_string(),
    }
}

/// Record `start..end` with `style` into `out` (sorted, non-overlapping, adjacent same-style
/// spans merged) without overwriting bytes already colored by an earlier rule.
fn add_span(out: &mut Vec<StyledSpan>, start: usize, end: usize, style: Style) {
    if start >= end {
        return;
    }
    let (mut s, e) = (start as u32, end as u32);
    if out.last().is_none_or(|last| last.end <= s) {
        match out.last_mut() {
            Some(last) if last.end == s && last.style == style => last.end = e,
            _ => out.push(StyledSpan { start: s, end: e, style }),
        }
        return;
    }
    let mut idx = out.partition_point(|span| span.end <= s);
    while s < e {
        if idx == out.len() || out[idx].start >= e {
            insert_span(out, idx, s, e, style);
            break;
        }
        let existing_start = out[idx].start;
        let existing_end = out[idx].end;
        if s < existing_start {
            insert_span(out, idx, s, existing_start, style);
        }
        s = existing_end;
        while idx < out.len() && out[idx].end <= s {
            idx += 1;
        }
    }
}

fn insert_span(out: &mut Vec<StyledSpan>, idx: usize, start: u32, end: u32, style: Style) {
    if idx > 0 && out[idx - 1].end == start && out[idx - 1].style == style {
        out[idx - 1].end = end;
        if idx < out.len() && out[idx - 1].end == out[idx].start && out[idx - 1].style == out[idx].style {
            out[idx - 1].end = out[idx].end;
            out.remove(idx);
        }
    } else if idx < out.len() && end == out[idx].start && style == out[idx].style {
        out[idx].start = start;
    } else {
        out.insert(idx, StyledSpan { start, end, style });
    }
}

impl Rule {
    /// Each stretch of `line` this rule colors, as byte ranges, until `each` returns false.
    /// `cache` is this rule's; `slots` any buffer, reused.
    fn spans_until(
        &self,
        cache: &mut meta::Cache,
        slots: &mut Vec<Option<NonMaxUsize>>,
        line: &str,
        mut each: impl FnMut(usize, usize) -> bool,
    ) {
        match self.group {
            Group::Whole => {
                // As `regex::Regex::find_iter`, which skips an empty match right after a match.
                let mut matches = Searcher::new(Input::new(line));
                while let Some(m) = matches.advance(|input| Ok(self.regex.search_with(cache, input))) {
                    if m.start() < m.end() && !each(m.start(), m.end()) {
                        break;
                    }
                }
            }
            Group::Index(i) => {
                // Slots for groups 0 to `i` only: the engine records no group past those, and
                // none at all past the whole match when `i` is 0.
                slots.clear();
                slots.resize(2 * (i + 1), None);
                let slot = |slots: &[Option<NonMaxUsize>], n: usize| slots[n].map(NonMaxUsize::get);
                let mut at = 0;
                while self.regex.search_slots_with(cache, &Input::new(line).span(at..line.len()), slots).is_some() {
                    let (Some(m_start), Some(m_end)) = (slot(slots, 0), slot(slots, 1)) else { break };
                    if let (Some(start), Some(end)) = (slot(slots, 2 * i), slot(slots, 2 * i + 1))
                        && start < end
                        && !each(start, end)
                    {
                        break;
                    }
                    if m_end > m_start {
                        at = m_end;
                    } else {
                        let Some(ch) = line[m_end..].chars().next() else { break };
                        at = m_end + ch.len_utf8();
                    }
                }
            }
            Group::Missing => {}
        }
    }
}

/// `pattern` with each word boundary (`\b`, `\B`, and their `{...}` forms) made an ASCII one,
/// `(?-u:\b)`, as in JavaScript, where Tabby's rules come from. Everything else stays Unicode.
///
/// A Unicode word boundary keeps the regex engine from using its fast DFA on text with any
/// non-ASCII character: it falls back to a far slower engine for the whole rule set, which
/// made highlighting rows with accented, Cyrillic or CJK text several milliseconds per frame.
/// On ASCII text the two kinds of boundary match the same places.
fn ascii_word_boundaries(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut chars = pattern.chars().peekable();
    // Nesting depth of character classes (`[a[b]]`, `[[:alpha:]]`); there `\b` is no boundary.
    let mut class = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(b @ ('b' | 'B')) if class == 0 => {
                    out.push_str("(?-u:\\");
                    out.push(b);
                    if chars.peek() == Some(&'{') {
                        for c in chars.by_ref() {
                            out.push(c);
                            if c == '}' {
                                break;
                            }
                        }
                    }
                    out.push(')');
                }
                Some(next) => {
                    out.push('\\');
                    out.push(next);
                }
                None => out.push('\\'),
            },
            '[' => {
                out.push('[');
                // POSIX classes (`[:alpha:]`) are not nested classes.
                if class > 0 && chars.peek() == Some(&':') {
                    for c in chars.by_ref() {
                        out.push(c);
                        if c == ']' {
                            break;
                        }
                    }
                    continue;
                }
                class += 1;
                // A `]` straight after `[` or `[^` is a literal one.
                if chars.peek() == Some(&'^') {
                    out.push(chars.next().unwrap());
                }
                if chars.peek() == Some(&']') {
                    out.push(chars.next().unwrap());
                }
            }
            ']' if class > 0 => {
                class -= 1;
                out.push(']');
            }
            _ => out.push(c),
        }
    }
    out
}

fn first_line(s: &str) -> String {
    s.lines().last().unwrap_or(s).trim().to_string()
}

/// Parse an imported file: one set object, an array of sets, or a saved [`FILE`].
pub fn parse(text: &str) -> Result<Vec<HighlightSet>> {
    let sets = parse_sets(text)?;
    if sets.is_empty() {
        bail!("the file contains no highlight sets");
    }
    Ok(sets)
}

/// One set object, an array of sets, or a saved [`FILE`]. The list may be empty: that's the
/// saved file once the user deletes every set.
fn parse_sets(text: &str) -> Result<Vec<HighlightSet>> {
    let (_, sets) = parse_saved(text)?;
    sets
}

/// The layout's version in `text` (the saved file's own, or 1 for a bare set or array) and its
/// sets, as [`parse_sets`] takes them. The sets are a result of their own, so a file whose
/// version is too new to know still says so when its sets can't be read.
fn parse_saved(text: &str) -> Result<(DataVersion, Result<Vec<HighlightSet>>)> {
    let mut value: Value = serde_json::from_str(text).context("not valid JSON")?;
    // A saved file holds "sets"; a single set has an "id" instead.
    if let Value::Object(file) = &mut value
        && !file.contains_key("id")
        && let Some(sets) = file.remove("sets")
    {
        let version = match file.get("version") {
            None => 1,
            Some(version) => version
                .as_u64()
                .and_then(|v| DataVersion::try_from(v).ok())
                .filter(|v| *v >= 1)
                .with_context(|| format!("unknown version {version}"))?,
        };
        if !sets.is_array() {
            bail!("\"sets\" is not a list of highlight sets");
        }
        return Ok((version, sets_in(sets)));
    }
    Ok((1, Ok(sets_in(value)?)))
}

fn sets_in(value: Value) -> Result<Vec<HighlightSet>> {
    Ok(match value {
        Value::Array(items) => items
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<HighlightSet>, _>>()
            .context("not a list of highlight sets")?,
        Value::Object(_) => vec![serde_json::from_value(value).context("not a highlight set")?],
        _ => bail!("expected a highlight set"),
    })
}

/// The saved highlight sets, or the bundled set on first run or when the file can't be read.
pub fn load(dir: &Path) -> (Vec<HighlightSet>, Option<Unreadable>) {
    let path = dir.join(FILE);
    let err = match fs::read_to_string(&path) {
        Ok(text) => match parse_saved(&text) {
            Ok((version, sets)) if version > VERSION => {
                // Left as it is: a later Komando wrote it. Its sets are used if they can be read.
                let sets = sets.unwrap_or_else(|_| parse(DEFAULT_SET).unwrap_or_default());
                return (sets, Some(Unreadable::newer(&path, version, VERSION, "your highlights", "highlights")));
            }
            Ok((_, Err(err))) => err,
            Ok((_, Ok(mut sets))) => {
                // Compare the whole set, not just its id: toggles, renames, imported fields
                // and edited rules all belong to the user and must survive an update.
                // Fast-path past parsing the bundled JSONs (~56 KiB) when no saved set can match
                // an earlier default set: all of them lack the newest rule.
                const DEFAULT_SET_ID: &str = "bd7f1935-5cd8-4330-a95a-f9088c85e282";
                let may_upgrade = sets.iter().any(|s| {
                    s.id == DEFAULT_SET_ID && !s.keywords.iter().any(|k| k.text == NEWEST_DEFAULT_RULE)
                });
                if may_upgrade
                    && let (Ok(legacy), Ok(muted), Ok(vivid), Ok(bundled)) = (
                        parse(LEGACY_DEFAULT_SET),
                        parse(MUTED_DEFAULT_SET),
                        parse(VIVID_DEFAULT_SET),
                        parse(DEFAULT_SET),
                    )
                {
                    for set in &mut sets {
                        if [&legacy, &muted, &vivid].iter().any(|earlier| earlier.first() == Some(set)) {
                            *set = bundled[0].clone();
                        }
                    }
                }
                return (sets, None);
            }
            Err(err) => err,
        },
        // First run: start with the bundled set.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (parse(DEFAULT_SET).unwrap_or_default(), None),
        Err(err) => anyhow::Error::from(err),
    };
    // Kept aside: the next save would otherwise replace the user's rules with the bundled set.
    (parse(DEFAULT_SET).unwrap_or_default(), Some(Unreadable::keep(&path, &err, "your highlights", "highlights")))
}

pub fn save(dir: &Path, sets: &[HighlightSet]) -> Result<()> {
    #[derive(Serialize)]
    struct Saved<'a> {
        version: DataVersion,
        sets: &'a [HighlightSet],
    }
    crate::model::create_private_dir(dir)?;
    write_atomic(&dir.join(FILE), serde_json::to_string_pretty(&Saved { version: VERSION, sets })?.as_bytes())
}

/// Export one set in the exchange format (a single set object).
pub fn export(set: &HighlightSet) -> Result<String> {
    Ok(serde_json::to_string_pretty(set)?)
}

/// Add imported sets; a set with the same id as an existing one replaces it.
/// Returns (added, replaced).
pub fn merge(existing: &mut Vec<HighlightSet>, imported: Vec<HighlightSet>) -> (usize, usize) {
    let (mut added, mut replaced) = (0, 0);
    for set in imported {
        if let Some(slot) = existing.iter_mut().find(|s| s.id == set.id) {
            *slot = set;
            replaced += 1;
        } else {
            existing.push(set);
            added += 1;
        }
    }
    (added, replaced)
}

/// Rule colors are picked for some background, not necessarily ours. Each is stepped until its
/// luminance passes a fixed threshold: on a light terminal very light colors (#00FF00,
/// #FFD700) are darkened, on a dark one very dark colors (#0000FF) are lightened. Colors that
/// already pass are left as they are. The thresholds were chosen for the bundled backgrounds;
/// contrast against the actual background isn't computed here.
///
/// Darkening keeps the color's hue and lifts its chroma (in OKLCH): scaling the channels
/// alone turned the pale information blue into slate and amber into olive.
pub fn readable_on(color: Rgb8, dark_background: bool) -> Rgb8 {
    let luminance = |c: Rgb8| {
        let lin = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    let mut c = color;
    for _ in 0..16 {
        if dark_background {
            // On the bundled backgrounds this gives 4.5:1 on dark Themes and Default. Brighter
            // Terminal Colors (Nord, One Half Dark, Dracula) get at least 3.75:1: more lift
            // would wash out red and amber. default_colors_read_on_every_terminal_theme
            // checks the bundled rules against them.
            if luminance(c) >= 0.27 {
                break;
            }
            let lift = |v: u8| (v as f32 + (255.0 - v as f32) * 0.15).round() as u8;
            c = Rgb8 { r: lift(c.r), g: lift(c.g), b: lift(c.b) };
        } else {
            // At least 5:1 on the bundled light backgrounds, with a margin for warm paper and
            // pale blue ones, not only white.
            return darken_vivid(color, |c| luminance(c) <= 0.12);
        }
    }
    c
}

/// `color` darkened in OKLCH until `dark_enough`, its hue kept and its chroma lifted by 40%
/// (as far as sRGB allows), so a darker color still reads as that color.
fn darken_vivid(color: Rgb8, dark_enough: impl Fn(Rgb8) -> bool) -> Rgb8 {
    if dark_enough(color) {
        return color;
    }
    let (mut lightness, chroma, hue) = oklch(color);
    let mut out = color;
    while lightness > 0.2 {
        lightness -= 0.02;
        out = from_oklch(lightness, chroma * 1.4, hue);
        if dark_enough(out) {
            break;
        }
    }
    out
}

/// A tint behind a match, and the text on it: `text`'s hue at low chroma, dark on a dark
/// terminal and pale on a light one, so the match reads as marked without shouting. The text
/// keeps its hue and chroma, its lightness moved (lifted on dark, deepened on light) until it
/// reads at 4.5:1 on the tint. With no text color the tint is neutral and the terminal's own
/// text color, which already reads on it, is kept.
pub fn tint(text: Option<Rgb8>, dark: bool) -> (Rgb8, Option<Rgb8>) {
    let (lightness, chroma, hue) = text.map(oklch).unwrap_or((0.7, 0., 0.));
    let fill = if dark {
        from_oklch(0.33, (chroma * 0.5).min(0.075), hue)
    } else {
        from_oklch(0.93, (chroma * 0.4).min(0.055), hue)
    };
    let text = text.map(|_| {
        let mut l = lightness;
        let mut out = from_oklch(l, chroma, hue);
        for _ in 0..60 {
            if contrast(out, fill) >= 4.5 {
                break;
            }
            l = if dark { (l + 0.015).min(0.99) } else { (l - 0.015).max(0.05) };
            out = from_oklch(l, chroma, hue);
        }
        out
    });
    (fill, text)
}

/// Black or white, whichever reads better on `background`.
fn text_on(background: Rgb8) -> Rgb8 {
    let (black, white) = (Rgb8 { r: 0, g: 0, b: 0 }, Rgb8 { r: 255, g: 255, b: 255 });
    if contrast(black, background) >= contrast(white, background) { black } else { white }
}

fn linear(v: u8) -> f32 {
    let v = v as f32 / 255.0;
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// WCAG 2 contrast ratio of two colors.
fn contrast(a: Rgb8, b: Rgb8) -> f32 {
    let luminance = |c: Rgb8| 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b);
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A color as OKLCH: lightness, chroma, hue in radians.
fn oklch(color: Rgb8) -> (f32, f32, f32) {
    let (r, g, b) = (linear(color.r), linear(color.g), linear(color.b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let lightness = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    (lightness, (a * a + b * b).sqrt(), b.atan2(a))
}

/// The sRGB color nearest to an OKLCH one: its chroma lowered until it fits the gamut.
fn from_oklch(lightness: f32, chroma: f32, hue: f32) -> Rgb8 {
    let to_srgb = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let v = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (v * 255.0).round() as u8
    };
    let mut chroma = chroma;
    loop {
        let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
        let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        let r = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s;
        let g = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s;
        let b = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
        let inside = |v: f32| (-1e-4..=1.0 + 1e-4).contains(&v);
        if (inside(r) && inside(g) && inside(b)) || chroma < 1e-4 {
            return Rgb8 { r: to_srgb(r), g: to_srgb(g), b: to_srgb(b) };
        }
        chroma *= 0.95;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kw(text: &str, color: &str) -> Keyword {
        serde_json::from_value(serde_json::json!({
            "text": text, "enabled": true, "foreground": true, "foregroundColor": color, "isCaseSensitive": true
        }))
        .unwrap()
    }

    fn color_at(h: &Highlighter, line: &str, needle: &str) -> Option<Rgb8> {
        let styles = h.styles(line)?;
        styles[line.find(needle)?].and_then(|s| s.fg)
    }

    #[test]
    fn bundled_set_parses_and_compiles() {
        let sets = parse(DEFAULT_SET).unwrap();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].name, "Linux & RHEL");
        let h = Highlighter::from_sets(&sets, &[]);
        assert!(h.skipped.is_empty(), "{:?}", h.skipped);
        assert_eq!(h.rule_count(), sets[0].keywords.len());
        assert!(sets[0].keywords.iter().all(|rule| rule.bg().is_none()));
    }

    #[test]
    fn word_boundaries_become_ascii() {
        let cases = [
            (r"\bhealthy\b", r"(?-u:\b)healthy(?-u:\b)"),
            (r"\Bx\b{start}y\b{end-half}", r"(?-u:\B)x(?-u:\b{start})y(?-u:\b{end-half})"),
            (r"a\\b", r"a\\b"), // An escaped backslash, then `b`.
            (r"[\b]\b", r"[\b](?-u:\b)"), // Inside a class it isn't a boundary.
            (r"[]\b]\b", r"[]\b](?-u:\b)"), // `]` first in a class is literal.
            (r"[^]a]\b", r"[^]a](?-u:\b)"),
            (r"[[:alpha:]\b]\b", r"[[:alpha:]\b](?-u:\b)"),
            (r"[a[b\b]]\b", r"[a[b\b]](?-u:\b)"),
            (r"\d+\s\w\p{L}", r"\d+\s\w\p{L}"),
            (r"trailing\", r"trailing\"),
        ];
        for (from, to) in cases {
            assert_eq!(ascii_word_boundaries(from), to, "{from}");
        }
    }

    /// The rewritten bundled rules compile, use the fast engine, and color ASCII text exactly as
    /// the rules as written do.
    #[test]
    fn ascii_word_boundaries_match_the_same_on_ascii_text() {
        let sets = parse(DEFAULT_SET).unwrap();
        let keywords: Vec<&Keyword> = sets.iter().flat_map(|s| s.keywords.iter()).collect();
        let rewritten = Highlighter::new(keywords.iter().copied());
        let unicode = Highlighter::compile(keywords.iter().map(|kw| (None, *kw)), false);
        assert!(rewritten.skipped.is_empty(), "{:?}", rewritten.skipped);
        assert_eq!(rewritten.rule_count(), unicode.rule_count());
        let lines = [
            "2026-11-14 container web is healthy, db unhealthy; WARNING: timeout",
            "healthyish unhealthy_x xhealthy ERROR: connection refused (exited 1)",
            "Active: active (running) since Fri; sshd[42]: Started OpenSSH; kernel: OOM",
            "a-healthy-b healthy.healthy (healthy) [unhealthy] health: starting",
        ];
        for line in lines {
            assert_eq!(rewritten.styles(line), unicode.styles(line), "{line}");
        }
    }

    /// Highlighting a screen of non-ASCII log rows with Unicode and with ASCII word boundaries.
    /// `KOMANDO_HIGHLIGHT_RULES` names another rules file to use instead of the bundled one.
    #[test]
    #[ignore]
    fn bench_word_boundaries_on_non_ascii_rows() {
        let text = std::env::var("KOMANDO_HIGHLIGHT_RULES")
            .map(|path| fs::read_to_string(path).unwrap())
            .unwrap_or_else(|_| DEFAULT_SET.to_string());
        let sets = parse(&text).unwrap();
        let keywords: Vec<&Keyword> = sets.iter().flat_map(|s| s.keywords.iter()).collect();
        let rows: Vec<String> = (0..42)
            .map(|i| {
                format!(
                    "2026-11-14T09:00:{i:02}Z INFO  Größe prüfen: Bestätigung für Einträge {i} ЗАПРОС обработан 获取 已完成 user=müller{i} took {i}ms"
                )
            })
            .collect();
        for (name, ascii) in [("unicode \\b", false), ("ascii \\b", true)] {
            let h = Highlighter::compile(keywords.iter().map(|kw| (None, *kw)), ascii);
            let start = std::time::Instant::now();
            let frames = 50;
            for _ in 0..frames {
                for row in &rows {
                    std::hint::black_box(h.styles(row));
                }
            }
            let per_frame = start.elapsed() / frames;
            eprintln!("{name}: {} rules, {per_frame:?} per 42-row frame", h.rule_count());
        }
    }

    #[test]
    fn first_rule_wins() {
        let h = Highlighter::new(&[kw("WARNING", "#111111"), kw("WARN", "#222222")]);
        assert_eq!(color_at(&h, "x WARNING y", "WARNING"), parse_hex("#111111"));
        assert_eq!(color_at(&h, "x WARN y", "WARN"), parse_hex("#222222"));
    }

    #[test]
    fn real_set_prefers_specific_rules() {
        let sets = parse(DEFAULT_SET).unwrap();
        let h = Highlighter::from_sets(&sets, &[]);
        assert_eq!(color_at(&h, "   Active: inactive (dead)", "inactive"), parse_hex("#A6ADB9"));
        assert_eq!(color_at(&h, "   Active: active (running)", "active"), parse_hex("#87C999"));
        assert_eq!(color_at(&h, "2026 ERROR pay timeout", "ERROR"), parse_hex("#FF4D4F"));
        assert_eq!(color_at(&h, "container is healthy", "healthy"), parse_hex("#87C999"));
        assert_eq!(color_at(&h, "container is unhealthy", "unhealthy"), parse_hex("#FF4D4F"));
    }

    #[test]
    fn rhel_diagnostics_highlight_values_and_keep_context_quiet() {
        let sets = parse(DEFAULT_SET).unwrap();
        let h = Highlighter::from_sets(&sets, &[]);
        for (line, needle, color) in [
            ("Nov 14 04:04:23 rhel-01 kernel: ACPI: INT_SRC_OVR", "kernel", "#B6A0D9"),
            ("systemd[1]: Starting OpenSSH server daemon...", "Starting", "#87BFEA"),
            ("systemd[1]: Started OpenSSH server daemon.", "Started", "#87C999"),
            ("   Active: failed (Result: exit-code)", "failed", "#FF4D4F"),
            ("   Active: active (exited)", "active (exited)", "#87C999"),
            ("   Active: inactive (dead)", "inactive (dead)", "#A6ADB9"),
            ("   Active: activating (start)", "activating", "#87BFEA"),
            ("sshd.service loaded active running OpenSSH server daemon", "active", "#87C999"),
            ("× httpd.service loaded failed failed The Apache HTTP Server", "failed", "#FF4D4F"),
            ("   Main PID: 123 (code=exited, status=0/SUCCESS)", "status=0/SUCCESS", "#87C999"),
            ("   Main PID: 123 (code=exited, status=1/FAILURE)", "status=1/FAILURE", "#FF4D4F"),
            ("Remote shell exited with code 1.", "exited", "#FF4D4F"),
            ("exited", "exited", "#FF4D4F"),
            ("web  nginx  Exited (137) 2 hours ago", "Exited", "#FF4D4F"),
            ("type=AVC msg=audit(1:2): avc:  denied  { read } permissive=0", "avc:  denied", "#FF4D4F"),
            ("type=AVC msg=audit(1:2): avc:  denied  { read } permissive=1", "avc:  denied", "#FFAA00"),
            ("Current mode:                   enforcing", "enforcing", "#87C999"),
            ("SELINUX=permissive", "permissive", "#FFAA00"),
            ("SELinux status:                 disabled", "disabled", "#FFAA00"),
            ("Overall Status: Disabled", "Disabled", "#87BFEA"),
            ("Overall Status: Not Registered", "Not Registered", "#FFAA00"),
            ("Overall Status: Registered", "Registered", "#87C999"),
            ("This system is not registered with an entitlement server.", "not registered", "#FFAA00"),
            ("Error: GPG check FAILED", "GPG check FAILED", "#FF4D4F"),
            ("Failed to download metadata for repo 'appstream'", "Failed to download metadata", "#FF4D4F"),
            ("  Installing : httpd-2.4.62-1.el9.x86_64", "Installing", "#87BFEA"),
            ("  Removing : old-package-1.0-1.el9.x86_64", "Removing", "#FFAA00"),
            ("Complete!", "Complete!", "#87C999"),
            ("RHSA-2026:12345 Critical/Sec. kernel-core", "RHSA-2026:12345", "#FFAA00"),
            ("RHBA-2026:12345 bug fix", "RHBA-2026:12345", "#87BFEA"),
            ("CVE-2026-12345", "CVE-2026-12345", "#FFAA00"),
            ("NetworkManager[10]: state change: ip-config -> activated", "activated", "#87C999"),
            ("NetworkManager[10]: state change: activated -> failed", "failed", "#FF4D4F"),
            ("ens192 ethernet disconnected --", "disconnected", "#FFAA00"),
            ("sshd[20]: Failed password for invalid user test from 192.0.2.1", "Failed password", "#FF4D4F"),
            ("kernel: Out of memory: Killed process 123 (java)", "Out of memory", "#FF4D4F"),
            ("kernel: BUG: unable to handle page fault", "BUG:", "#FF4D4F"),
            ("kernel: XFS (dm-0): Corruption detected. Unmount and run xfs_repair", "Corruption detected", "#FF4D4F"),
            ("app: ERROR unexpected failure", "ERROR", "#FF4D4F"),
            ("app: warning request timed out", "warning", "#FFAA00"),
            ("app: errors=0 failed=0", "failed=0", "#A6ADB9"),
        ] {
            let styles = h.styles(line).unwrap_or_else(|| panic!("no highlight for {line:?}"));
            let start = line.find(needle).unwrap();
            assert!(styles[start..start + needle.len()].iter().all(|s| s.and_then(|s| s.fg) == parse_hex(color)), "{needle:?} in {line:?}");
        }
        for (line, plain) in [
            ("   Active: active (running)", "Active:"),
            ("Main PID: 123 (code=exited, status=0/SUCCESS)", "code=exited"),
            ("   Main PID: 123 (code=exited, status=1/FAILURE)", "code=exited"),
            ("Nov 14 04:04:23 rhel-01 kernel: ACPI: INT_SRC_OVR", "ACPI: INT_SRC_OVR"),
            ("  Installing : httpd-2.4.62-1.el9.x86_64", "httpd-2.4.62-1.el9.x86_64"),
            ("health: starting", "health:"),
            ("RHBA-2026:12345 bug fix", "bug fix"),
            ("systemd-shutdown[1]: Remounting filesystem read-only", "Remounting filesystem read-only"),
        ] {
            let styles = h.styles(line).unwrap();
            let start = line.find(plain).unwrap();
            assert!(styles[start..start + plain.len()].iter().all(Option::is_none), "{plain:?} in {line:?}");
        }
    }

    #[test]
    fn default_rules_do_not_match_inside_unrelated_words() {
        let sets = parse(DEFAULT_SET).unwrap();
        let h = Highlighter::from_sets(&sets, &[]);
        for line in ["ERRATA", "TERROR", "WARNINGS", "information", "DEBUGGER", "isActive", "unexited", "healthyish", "kernelish"] {
            assert!(h.styles(line).is_none(), "unexpected highlight in {line:?}");
        }
    }

    #[test]
    fn default_colors_read_on_every_terminal_theme() {
        let sets = parse(DEFAULT_SET).unwrap();
        let themes = crate::theme::DARK_THEMES.iter().chain(crate::theme::LIGHT_THEMES.iter())
            .map(|t| (t.name, crate::theme::TerminalPalette::from_theme(t), 4.5));
        let colors = crate::theme::DARK_TERMINAL_COLORS.iter().chain(crate::theme::LIGHT_TERMINAL_COLORS)
            .map(|c| (c.name, crate::theme::TerminalPalette::from_colors(c), if c.id == "default" { 4.5 } else { 3.75 }));
        for (name, palette, minimum) in themes.chain(colors) {
            let bg = palette.background;
            let bg = (bg.r as u32) << 16 | (bg.g as u32) << 8 | bg.b as u32;
            for rule in &sets[0].keywords {
                let c = readable_on(rule.fg().unwrap(), palette.dark);
                let fg = (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32;
                let contrast = crate::theme::contrast(fg, bg);
                assert!(contrast >= minimum, "{name}: {fg:06x} has {contrast:.2}:1 contrast");
            }
        }
    }

    #[test]
    fn only_untouched_saved_defaults_are_upgraded() {
        let dir = std::env::temp_dir().join(format!("komando-highlights-{}", uuid::Uuid::new_v4()));
        let legacy = parse(LEGACY_DEFAULT_SET).unwrap();
        let muted = parse(MUTED_DEFAULT_SET).unwrap();
        let vivid = parse(VIVID_DEFAULT_SET).unwrap();
        let bundled = parse(DEFAULT_SET).unwrap();
        assert!(bundled[0].keywords.iter().any(|k| k.text == NEWEST_DEFAULT_RULE));
        assert_eq!(legacy[0].id, bundled[0].id, "disabled-set preferences must keep working");
        assert_eq!(load(&dir).0, bundled, "first run uses the current bundle");
        save(&dir, &legacy).unwrap();
        assert_eq!(load(&dir).0, bundled);
        save(&dir, &muted).unwrap();
        assert_eq!(load(&dir).0, bundled, "untouched muted defaults get the vivid palette");
        save(&dir, &vivid).unwrap();
        assert_eq!(load(&dir).0, bundled, "untouched vivid defaults get the exited rule");

        for original in [&legacy[0], &muted[0], &vivid[0]] {
            let mut renamed = original.clone();
            renamed.name = "My Linux rules".into();
            let mut toggled = original.clone();
            toggled.keywords[0].enabled = false;
            let mut recolored = original.clone();
            recolored.keywords[0].foreground_color = Some("#abcdef".into());
            let mut reordered = original.clone();
            reordered.keywords.swap(0, 1);
            let mut imported = original.clone();
            imported.extra.insert("custom".into(), Value::Bool(true));
            for modified in [renamed, toggled, recolored, reordered, imported, bundled[0].clone()] {
                save(&dir, std::slice::from_ref(&modified)).unwrap();
                assert_eq!(load(&dir).0, vec![modified]);
            }
        }
        let mut custom = legacy[0].clone();
        custom.id = "custom".into();
        save(&dir, &[legacy[0].clone(), custom.clone()]).unwrap();
        assert_eq!(load(&dir).0, vec![bundled[0].clone(), custom]);
        save(&dir, &[]).unwrap();
        let (sets, unreadable) = load(&dir);
        assert!(sets.is_empty() && unreadable.is_none(), "deleted sets must stay deleted");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn highlights_are_saved_with_their_version_and_older_files_still_load() {
        let dir = std::env::temp_dir().join(format!("komando-highlights-{}", uuid::Uuid::new_v4()));
        let mut mine = parse(DEFAULT_SET).unwrap().remove(0);
        mine.id = "mine".into();
        save(&dir, std::slice::from_ref(&mine)).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(dir.join(FILE)).unwrap()).unwrap();
        assert_eq!(saved["version"], VERSION);
        assert_eq!(load(&dir), (vec![mine.clone()], None));
        // As versions before 1 wrote it: a bare array.
        fs::write(dir.join(FILE), serde_json::to_string(&[&mine]).unwrap()).unwrap();
        assert_eq!(load(&dir), (vec![mine.clone()], None));
        // A saved file can be imported too.
        assert_eq!(parse(&serde_json::to_string(&saved).unwrap()).unwrap(), vec![mine]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn highlights_from_a_newer_komando_are_used_but_not_saved_over() {
        let dir = std::env::temp_dir().join(format!("komando-highlights-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let newer = r#"{"version": 2, "sets": [{"id": "mine", "name": "Mine", "keywords": [], "shape": "new"}]}"#;
        fs::write(dir.join(FILE), newer).unwrap();
        let (sets, unreadable) = load(&dir);
        assert_eq!(sets.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["mine"]);
        assert!(unreadable.unwrap().in_place.is_some_and(|held| held.newer));
        assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), newer);

        fs::write(dir.join(FILE), r#"{"version": 2, "sets": [{"renamed": true}]}"#).unwrap();
        let (sets, unreadable) = load(&dir);
        assert_eq!(sets, parse(DEFAULT_SET).unwrap(), "the bundled set stands in");
        assert!(unreadable.unwrap().in_place.is_some_and(|held| held.newer));
        assert!(dir.join(FILE).exists(), "not moved aside");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_highlights_are_kept_aside_rather_than_overwritten() {
        let dir = std::env::temp_dir().join(format!("komando-highlights-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let corrupt = r#"[{"id": "mine", "name": "My rules", "keywords": [{"text": "#;
        fs::write(dir.join(FILE), corrupt).unwrap();
        let (sets, unreadable) = load(&dir);
        assert_eq!(sets, parse(DEFAULT_SET).unwrap(), "the bundled set stands in");
        let unreadable = unreadable.expect("the user is told");
        assert_eq!(unreadable.in_place, None);
        assert!(!dir.join(FILE).exists(), "the next save must not overwrite it");
        let kept: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        let name = kept[0].file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("highlights.json.broken-"), "{name}");
        assert!(unreadable.message.contains(&kept[0].display().to_string()), "{}", unreadable.message);
        assert_eq!(fs::read_to_string(&kept[0]).unwrap(), corrupt);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn plain_text_is_not_a_regex_and_case_rules_apply() {
        let mut dot = kw("a.b", "#123456");
        dot.is_case_sensitive = Some(false);
        let h = Highlighter::new(&[dot]);
        assert!(h.styles("axb").is_none());
        assert_eq!(color_at(&h, "A.B", "A.B"), parse_hex("#123456"));
        let h = Highlighter::new(&[kw("Error", "#123456")]);
        assert!(h.styles("error").is_none());
    }

    #[test]
    fn match_group_colors_only_the_group() {
        let mut k = kw(r"health:\s*(starting)", "#FFA500");
        k.is_reg_exp = Some(true);
        k.is_match_group = Some(true);
        k.match_group = Some("1".into());
        let h = Highlighter::new(&[k]);
        let line = "health: starting";
        let styles = h.styles(line).unwrap();
        assert!(styles[0].is_none());
        assert!(styles[line.find("starting").unwrap()].is_some());
    }

    #[test]
    fn bad_regex_and_js_rules_are_skipped() {
        let mut bad = kw("(?<=x)y", "#fff");
        bad.is_reg_exp = Some(true);
        let mut js = kw("anything", "#fff");
        js.extra.insert("isJS".into(), Value::Bool(true));
        let h = Highlighter::new(&[bad, js, kw("ok", "#fff")]);
        assert_eq!(h.skipped.len(), 2);
        assert_eq!(h.rule_count(), 1);
    }

    #[test]
    fn export_keeps_fields_and_reimports_identically() {
        // Imported legacy/Tabby fields must still round-trip even though the new bundle
        // no longer carries these unused options.
        let sets = parse(LEGACY_DEFAULT_SET).unwrap();
        let exported = export(&sets[0]).unwrap();
        assert!(exported.contains("\"isJS\": false"));
        assert!(exported.contains("\"backgroundColor\": \"0\""));
        assert_eq!(parse(&exported).unwrap(), sets);
    }

    #[test]
    fn import_replaces_same_id_and_adds_new() {
        let mut existing = parse(DEFAULT_SET).unwrap();
        let mut copy = existing[0].clone();
        copy.name = "Renamed".into();
        let mut other = existing[0].clone();
        other.id = "other".into();
        assert_eq!(merge(&mut existing, vec![copy, other]), (1, 1));
        assert_eq!(existing.len(), 2);
        assert_eq!(existing[0].name, "Renamed");
    }

    #[test]
    fn disabled_sets_and_rules_are_ignored() {
        let sets = parse(DEFAULT_SET).unwrap();
        assert_eq!(Highlighter::from_sets(&sets, &[sets[0].id.clone()]).rule_count(), 0);
        let mut k = kw("x", "#fff");
        k.enabled = false;
        assert_eq!(Highlighter::new(&[k]).rule_count(), 0);
    }

    #[test]
    fn the_rule_at_a_spot_is_the_one_painting_it() {
        let set = |id: &str, keywords: Vec<Keyword>| HighlightSet {
            id: id.into(),
            name: id.into(),
            keywords,
            extra: Default::default(),
        };
        let mut off = kw("fail", "#f00");
        off.enabled = false;
        let sets = [set("a", vec![off, kw("failed", "#f00")]), set("b", vec![kw("fail", "#0f0"), kw("ok", "#0f0")])];
        let h = Highlighter::from_sets(&sets, &[]);
        let line = "it failed, ok";
        // "failed" from set a comes first and paints the word, so it is the one named.
        let hit = h.rule_at(line, line.find("led").unwrap()).unwrap();
        assert_eq!(hit.source, RuleSource { set: "a".into(), index: 1 });
        assert_eq!(hit.matched, "failed");
        assert_eq!(h.rule_at(line, line.find("ok").unwrap()).unwrap().source, RuleSource { set: "b".into(), index: 1 });
        assert_eq!(h.rule_at(line, 0), None, "nothing colors it");
        assert_eq!(Highlighter::new(&[kw("ok", "#fff")]).rule_at("ok", 0), None, "no set to point to");
    }

    fn draft(text: &str) -> RuleDraft {
        RuleDraft { text: text.into(), foreground: Some("#FF4D4F".into()), ..RuleDraft::default() }
    }

    #[test]
    fn a_draft_becomes_a_rule_that_colors_what_it_describes() {
        let mut d = draft(r"status=(?P<code>\d+)");
        d.regex = true;
        d.group = "code".into();
        d.bold = true;
        let rule = d.build(None).unwrap();
        assert!(rule.enabled);
        let h = Highlighter::new(&[rule]);
        let line = "exit status=137 now";
        let styles = h.styles(line).unwrap();
        assert!(styles[line.find("status").unwrap()].is_none(), "only the group is colored");
        let s = styles[line.find("137").unwrap()].unwrap();
        assert_eq!(s.fg, parse_hex("#FF4D4F"));
        assert!(s.bold);
    }

    #[test]
    fn drafts_that_cannot_work_say_why() {
        let cases = [
            (RuleDraft { text: "  ".into(), ..draft("") }, "Enter"),
            (RuleDraft { regex: true, ..draft("(unclosed") }, "regular expression"),
            (RuleDraft { regex: true, ..draft(r"(?<=x)y") }, "regular expression"),
            (RuleDraft { regex: true, group: "2".into(), ..draft("(a)") }, "no group 2"),
            (RuleDraft { regex: true, group: "name".into(), ..draft("(a)") }, "no group name"),
            (RuleDraft { foreground: Some("red".into()), ..draft("x") }, "Text color"),
            (RuleDraft { fill: true, background: Some("#12".into()), ..draft("x") }, "Fill color"),
            (RuleDraft { foreground: None, ..draft("x") }, "colors nothing"),
        ];
        for (d, expected) in cases {
            let err = d.build(None).unwrap_err();
            assert!(err.contains(expected), "{d:?}: {err}");
        }
        // A group on a plain-text rule is ignored rather than refused: plain text has no groups.
        assert!(RuleDraft { group: "1".into(), ..draft("x") }.build(None).is_ok());
    }

    /// Opening a rule in the editor and saving it unchanged must not rewrite it, so exported
    /// sets stay what was imported.
    #[test]
    fn saving_an_unchanged_rule_gives_back_the_same_rule() {
        for text in [DEFAULT_SET, LEGACY_DEFAULT_SET] {
            for rule in &parse(text).unwrap()[0].keywords {
                if rule.extra.get("isJS").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                assert_eq!(&RuleDraft::from_keyword(rule).build(Some(rule)).unwrap(), rule, "{}", rule.text);
            }
        }
    }

    #[test]
    fn editing_keeps_what_the_editor_does_not_show() {
        let mut rule = kw("old", "#123456");
        rule.enabled = false;
        rule.extra.insert("custom".into(), Value::Bool(true));
        let mut d = RuleDraft::from_keyword(&rule);
        d.text = "new".into();
        d.foreground = None;
        d.fill = true;
        d.background = Some("#abc".into());
        let edited = d.build(Some(&rule)).unwrap();
        assert_eq!(edited.text, "new");
        assert!(!edited.enabled, "a switched-off rule stays off");
        assert_eq!(edited.extra.get("custom"), Some(&Value::Bool(true)));
        assert_eq!(edited.fg(), None, "the removed text color is off");
        assert_eq!(edited.bg(), parse_hex("#AABBCC"));
        assert_eq!(edited.background_color.as_deref(), Some("#AABBCC"), "stored in the long form");
    }

    #[test]
    fn a_fill_is_off_a_tint_or_a_color() {
        let mut rule = kw("x", "#FF4D4F");
        assert_eq!(rule.fill(), Fill::Off);
        rule.background = Some(true);
        assert_eq!(rule.fill(), Fill::Tint, "on without a color");
        rule.background_color = Some("#123456".into());
        assert_eq!(rule.fill(), Fill::Color(parse_hex("#123456").unwrap()));
        rule.background = Some(false);
        assert_eq!(rule.fill(), Fill::Off, "off keeps the color for later");
        assert_eq!(rule.background_color.as_deref(), Some("#123456"));
        // Tabby writes "0" for no color; it never meant a fill.
        rule.background = Some(true);
        rule.background_color = Some("0".into());
        assert_eq!(rule.fill(), Fill::Off);
    }

    #[test]
    fn a_tint_reads_on_both_kinds_of_terminal() {
        for (hex, name) in SWATCHES {
            let color = parse_hex(hex).unwrap();
            for dark in [false, true] {
                let (fill, text) = tint(Some(color), dark);
                let text = text.unwrap();
                assert!(contrast(text, fill) >= 4.5, "{name}, dark={dark}: {:.2}", contrast(text, fill));
                // Quiet: close to the terminal it sits on, so a line of matches isn't a wall.
                let terminal = if dark { Rgb8 { r: 0x1e, g: 0x1e, b: 0x1e } } else { Rgb8 { r: 255, g: 255, b: 255 } };
                assert!(contrast(fill, terminal) < 1.6, "{name}, dark={dark}: fill too loud");
                // The same color family: a chromatic swatch keeps its hue in the fill.
                let ((_, c1, h1), (_, c2, h2)) = (oklch(color), oklch(fill));
                if c1 > 0.05 && c2 > 0.02 {
                    let drift = (h1 - h2).abs().min(std::f32::consts::TAU - (h1 - h2).abs());
                    assert!(drift < 0.35, "{name}, dark={dark}: hue drifted {drift}");
                }
            }
        }
        // No text color: a neutral fill under the terminal's own text.
        let (fill, text) = tint(None, true);
        assert_eq!(text, None);
        assert!(fill.r == fill.g && fill.g == fill.b);
    }

    #[test]
    fn text_on_a_color_fill_stays_readable() {
        let mut rule = kw("x", "#FF4D4F");
        rule.background = Some(true);
        rule.background_color = Some("#FF4D4F".into());
        let shown = rule.display(true);
        assert_ne!(shown.fg, rule.fg(), "red on red would hide the match");
        assert!(contrast(shown.fg.unwrap(), shown.bg.unwrap()) >= 3.0);
        // A text color that reads on the fill is kept as chosen.
        rule.background_color = Some("#123456".into());
        rule.foreground_color = Some("#00FF00".into());
        assert_eq!(rule.display(true).fg, parse_hex("#00FF00"));
    }

    #[test]
    fn the_fill_switch_round_trips_through_the_editor() {
        let mut rule = kw("x", "#FF4D4F");
        rule.background = Some(true);
        let d = RuleDraft::from_keyword(&rule);
        assert!(d.fill && d.background.is_none(), "a tint has no color of its own");
        assert_eq!(d.build(Some(&rule)).unwrap(), rule);
        // A chosen color survives switching the fill off and on.
        let colored = RuleDraft { background: Some("#123456".into()), ..d.clone() }.build(Some(&rule)).unwrap();
        let off = RuleDraft { fill: false, ..RuleDraft::from_keyword(&colored) }.build(Some(&colored)).unwrap();
        assert_eq!(off.fill(), Fill::Off);
        let on = RuleDraft { fill: true, ..RuleDraft::from_keyword(&off) }.build(Some(&off)).unwrap();
        assert_eq!(on.fill(), Fill::Color(parse_hex("#123456").unwrap()));
        // A fill alone is enough for a rule.
        assert!(RuleDraft { foreground: None, fill: true, ..draft("x") }.build(None).is_ok());
    }

    #[test]
    fn darkening_for_a_light_terminal_keeps_the_hue() {
        // The bundled information blue stays a blue, not slate.
        let info = readable_on(parse_hex("#87BFEA").unwrap(), false);
        assert!(info.b > info.g && info.g > info.r && info.b as i32 - info.r as i32 > 100, "{info:?}");
        // Amber stays amber rather than olive: clearly more red than blue.
        let amber = readable_on(parse_hex("#FFAA00").unwrap(), false);
        assert!(amber.r > amber.g && amber.g > amber.b + 40, "{amber:?}");
    }

    #[test]
    fn colors_are_adjusted_to_read_on_the_terminal() {
        let lime = parse_hex("#00FF00").unwrap();
        assert_eq!(readable_on(lime, true), lime);
        let adjusted = readable_on(lime, false);
        assert!(adjusted.g < lime.g);
        let blue = parse_hex("#0000FF").unwrap();
        let lifted = readable_on(blue, true);
        assert!(lifted.r > 0 && lifted.b == 0xff, "{lifted:?}");
        assert_eq!(readable_on(blue, false), blue);
        assert_eq!(parse_hex("#abc"), Some(Rgb8 { r: 0xaa, g: 0xbb, b: 0xcc }));
        assert_eq!(parse_hex("0"), None);
    }
    /// Representative terminal repaint, including the per-cell contrast work done by the
    /// renderer. Run explicitly in release mode; reports timings without flaky thresholds.
    #[test]
    #[ignore]
    fn stress_highlight_repaints() {
        let sets = parse(DEFAULT_SET).unwrap();
        let h = Highlighter::from_sets(&sets, &[]);
        let rows: Vec<String> = (0..40).map(|i| format!(
            "2026-11-12T18:22:31 INFO project-{i:03} 192.168.0.20 Active: active (running) health: starting ERROR timeout WARNING {}",
            "successful ".repeat(4)
        )).collect();
        for dark in [true, false] {
            for prepared in [false, true] {
                let start = std::time::Instant::now();
                for _ in 0..500 {
                    for row in &rows {
                        let styles = if prepared { h.styles_for_background(row, dark) } else { h.styles(row) }.unwrap();
                        for style in styles.into_iter().flatten() {
                            if let Some(c) = style.fg {
                                std::hint::black_box(if prepared || style.bg.is_some() { c } else { readable_on(c, dark) });
                            }
                        }
                    }
                }
                eprintln!("highlight repaint dark={dark} prepared={prepared}: {:?}/frame (40 rows, 500 frames)", start.elapsed() / 500);
            }
        }
    }

    #[test]
    fn prepared_styles_preserve_matches_precedence_and_backgrounds() {
        let mut background = kw("special", "#00ff00");
        background.background = Some(true);
        background.background_color = Some("#123456".into());
        let mut group = kw(r"health: (?P<state>starting)", "#0000ff");
        group.is_reg_exp = Some(true);
        group.is_match_group = Some(true);
        group.match_group = Some("state".into());
        let sets = parse(DEFAULT_SET).unwrap();
        let h = Highlighter::new(sets[0].keywords.iter().chain([&background, &group]));
        for dark in [false, true] {
            for line in ["WARNING WARN ERROR café 日本語", "special health: starting", "no matches here", ""] {
                let expected = h.styles(line).map(|styles| styles.into_iter().map(|s| s.map(|s| Style {
                    fg: s.fg.map(|c| if s.bg.is_some() { c } else { readable_on(c, dark) }),
                    ..s
                })).collect::<Vec<_>>());
                assert_eq!(h.styles_for_background(line, dark), expected, "{line}, dark={dark}");
            }
        }
    }

    #[test]
    fn spans_match_per_byte_styles_for_overlapping_and_adjacent_rules() {
        let mut group = kw(r"status=(?P<code>\d+)", "#00ff00");
        group.is_reg_exp = Some(true);
        group.is_match_group = Some(true);
        group.match_group = Some("code".into());
        let mut missing = kw(r"(abc)", "#123456");
        missing.is_reg_exp = Some(true);
        missing.is_match_group = Some(true);
        missing.match_group = Some("nope".into());
        let mut empty = kw(r"z*", "#abcdef");
        empty.is_reg_exp = Some(true);
        let sets = parse(DEFAULT_SET).unwrap();
        let extra = [
            kw("bc", "#ff0000"),
            kw("ab", "#ff0000"),
            kw("cd", "#ff0000"),
            kw("abcdef", "#0000ff"),
            group,
            missing,
            empty,
        ];
        let h = Highlighter::new(sets[0].keywords.iter().chain(extra.iter()));
        let lines = [
            "abcdef abcdef",
            "WARNING WARN ERROR status=404 café 日本語",
            "Active: active (running) health: starting avc:  denied permissive=1",
            "zzza",
            "no matches at all here",
            "",
        ];
        let mut spans = Vec::new();
        for dark in [false, true] {
            for line in lines {
                let mut expanded = vec![None; line.len()];
                let any = h.spans_for_background_into(line, dark, &mut spans);
                if any {
                    for w in spans.windows(2) {
                        assert!(w[0].end <= w[1].start, "overlapping or unsorted: {spans:?}");
                        assert!(w[0].end < w[1].start || w[0].style != w[1].style, "unmerged adjacent: {spans:?}");
                    }
                    for span in &spans {
                        assert!(span.start < span.end);
                        expanded[span.start as usize..span.end as usize].fill(Some(span.style));
                    }
                }
                let expected = h.styles_for_background(line, dark).unwrap_or_else(|| vec![None; line.len()]);
                assert_eq!(expanded, expected, "{line:?}, dark={dark}");
            }
        }
    }

    /// Highlighting as it was with the `regex` crate's own `RegexSet` and `Regex`, before
    /// searching moved to `regex_automata` with per-thread caches. Every keyword must compile.
    fn regex_crate_styles(keywords: &[Keyword], line: &str) -> Option<Vec<Option<Style>>> {
        let rules: Vec<_> = keywords
            .iter()
            .map(|kw| {
                let pattern = if kw.is_regex() { ascii_word_boundaries(&kw.text) } else { regex::escape(&kw.text) };
                let regex = regex::RegexBuilder::new(&pattern).case_insensitive(!kw.case_sensitive()).build().unwrap();
                let group = match (kw.is_match_group.unwrap_or(false), kw.match_group.as_deref().map(str::trim)) {
                    (true, Some(g)) if !g.is_empty() => match g.parse::<usize>() {
                        Ok(i) => (i < regex.captures_len()).then_some(i),
                        Err(_) => regex.capture_names().position(|name| name == Some(g)),
                    }
                    .map_or(Group::Missing, Group::Index),
                    _ => Group::Whole,
                };
                let flags = if kw.case_sensitive() { "" } else { "(?i)" };
                let style = Style { fg: kw.fg(), bg: kw.bg(), bold: kw.bold.unwrap_or(false) };
                (format!("{flags}{pattern}"), regex, group, style)
            })
            .collect();
        let set = regex::RegexSet::new(rules.iter().map(|r| &r.0)).unwrap();
        let matched = set.matches(line);
        if !matched.matched_any() {
            return None;
        }
        let mut out = vec![None; line.len()];
        let mut color = |start: usize, end: usize, style: Style| {
            for slot in &mut out[start..end] {
                slot.get_or_insert(style);
            }
        };
        for index in matched.iter() {
            let (_, regex, group, style) = &rules[index];
            match *group {
                Group::Whole => {
                    for m in regex.find_iter(line).filter(|m| m.start() < m.end()) {
                        color(m.start(), m.end(), *style);
                    }
                }
                Group::Index(i) => {
                    let mut locs = regex.capture_locations();
                    let mut at = 0;
                    while let Some(m) = regex.captures_read_at(&mut locs, line, at) {
                        if let Some((start, end)) = locs.get(i)
                            && start < end
                        {
                            color(start, end, *style);
                        }
                        if m.end() > m.start() {
                            at = m.end();
                        } else {
                            let Some(ch) = line[m.end()..].chars().next() else { break };
                            at = m.end() + ch.len_utf8();
                        }
                    }
                }
                Group::Missing => {}
            }
        }
        Some(out)
    }

    /// Rules that stress what the engine change could get wrong: empty matches, groups that
    /// don't take part, names, case, anchors, non-ASCII text and word boundaries.
    fn tricky_rules() -> Vec<Keyword> {
        let regex = |text: &str, color: &str, group: Option<&str>, case_sensitive: bool| {
            let mut k = kw(text, color);
            k.is_reg_exp = Some(true);
            k.is_case_sensitive = Some(case_sensitive);
            if let Some(g) = group {
                k.is_match_group = Some(true);
                k.match_group = Some(g.into());
            }
            k
        };
        let mut plain = kw("warn", "#101010");
        plain.is_case_sensitive = Some(false);
        vec![
            plain,
            regex(r"(a|(b))+", "#202020", Some("2"), true),
            regex(r"x*", "#303030", None, true),
            regex(r"(?P<n>\d*)k", "#404040", Some("n"), true),
            regex(r"^\s*(\w+):", "#505050", Some("1"), true),
            regex(r"\bmüller\d+\b", "#606060", None, false),
            regex(r"(?:é|e)+", "#707070", None, true),
            regex(r"$", "#808080", None, true),
            regex(r"(foo)?bar", "#909090", Some("1"), true),
            regex(r"запрос", "#a0a0a0", None, false),
            regex(r"[[:alpha:]]+\b", "#b0b0b0", None, true),
            regex(r"\B\d", "#c0c0c0", Some("0"), true),
            regex(r"(?P<word>\w)(?P<empty>)", "#d0d0d0", Some("empty"), true),
            regex(r"(nope)?", "#e0e0e0", Some("1"), true),
            regex(r"已|完成", "#f0f0f0", None, true),
            regex(r".", "#0f0f0f", None, true),
        ]
    }

    fn equivalence_lines() -> Vec<String> {
        let mut lines: Vec<String> = [
            "",
            " ",
            "WARNING WARN warn Warn ERROR status=404 café 日本語",
            "  key: value abba bbb aab foobar bar xbarx",
            "2026-11-14T09:00:07Z INFO  Größe prüfen: Bestätigung für Einträge 7 ЗАПРОС обработан 获取 已完成 user=müller7 took 7ms",
            "Active: active (running) health: starting avc:  denied permissive=1",
            "xxxx 12k k 0k éeéé e\u{301} \u{1F600}x\u{1F600}",
            "   Main PID: 123 (code=exited, status=1/FAILURE)",
            "Nov 14 04:04:23 rhel-01 kernel: ACPI: INT_SRC_OVR",
        ]
        .map(String::from)
        .to_vec();
        // Every pair of fragments, so matches meet at the seams.
        let fragments = ["ab", "x", "9k", "é", "müller1", "ЗАПРОС", "bar", "WARN", " ", "已", ":", "foo"];
        for a in fragments {
            for b in fragments {
                lines.push(format!("{a}{b}{a}"));
            }
        }
        lines
    }

    #[test]
    fn matches_exactly_as_the_regex_crate_did() {
        let sets = parse(DEFAULT_SET).unwrap();
        let muted = parse(MUTED_DEFAULT_SET).unwrap();
        let rule_lists = [
            tricky_rules(),
            sets[0].keywords.clone(),
            muted[0].keywords.clone(),
            sets[0].keywords.iter().cloned().chain(tricky_rules()).collect(),
            tricky_rules().into_iter().chain(sets[0].keywords.iter().cloned()).collect(),
        ];
        let lines = equivalence_lines();
        let mut spans = Vec::new();
        for rules in &rule_lists {
            let rules: Vec<Keyword> = rules.iter().filter(|k| k.enabled).cloned().collect();
            let h = Highlighter::new(&rules);
            assert!(h.skipped.is_empty(), "{:?}", h.skipped);
            assert_eq!(h.rule_count(), rules.len());
            for line in &lines {
                let expected = regex_crate_styles(&rules, line);
                assert_eq!(h.styles(line), expected, "{line:?}");
                let expanded = h.spans_into(line, &mut spans).then(|| {
                    let mut out = vec![None; line.len()];
                    for span in &spans {
                        out[span.start as usize..span.end as usize].fill(Some(span.style));
                    }
                    out
                });
                // Spans leave out a line that matched but colors nothing (only empty matches).
                let expected = expected.filter(|styles| styles.iter().any(Option::is_some));
                assert_eq!(expanded, expected, "{line:?}");
            }
        }
    }

    #[test]
    fn build_errors_read_as_the_regex_crate_words_them() {
        let mut bad = kw("(unclosed", "#ff0000");
        bad.is_reg_exp = Some(true);
        let mut huge = kw(r"\w{1000}\w{1000}", "#ff0000");
        huge.is_reg_exp = Some(true);
        let h = Highlighter::new([&bad, &huge]);
        let words = |text: &str| {
            let err = regex::RegexBuilder::new(&ascii_word_boundaries(text))
                .case_insensitive(false)
                .size_limit(512 * 1024)
                .dfa_size_limit(512 * 1024)
                .build()
                .unwrap_err();
            first_line(&err.to_string())
        };
        assert_eq!(h.skipped, vec![(bad.text.clone(), words(&bad.text)), (huge.text.clone(), words(&huge.text))]);
        assert!(h.skipped[1].1.starts_with("Compiled regex exceeds size limit"), "{:?}", h.skipped);
    }

    #[test]
    fn highlighters_share_threads_without_mixing_scratch() {
        fn shared<T: Send + Sync>(_: &T) {}
        let sets = parse(DEFAULT_SET).unwrap();
        let tricky = tricky_rules();
        let rule_lists: [Vec<Keyword>; 2] =
            [&sets[0].keywords, &tricky].map(|rules| rules.iter().filter(|k| k.enabled).cloned().collect());
        // More highlighters than a thread keeps scratch for, used in turn on every line.
        let highlighters: Vec<(std::sync::Arc<Highlighter>, &[Keyword])> = (0..6)
            .map(|i| {
                let rules = &rule_lists[i % 2];
                (std::sync::Arc::new(Highlighter::new(rules)), rules.as_slice())
            })
            .collect();
        shared(&highlighters[0].0);
        let lines = equivalence_lines();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for line in &lines {
                        for (h, rules) in &highlighters {
                            assert_eq!(h.styles(line), regex_crate_styles(rules, line), "{line:?}");
                        }
                    }
                });
            }
        });
    }
}
