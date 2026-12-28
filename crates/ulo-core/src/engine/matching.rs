//! Finding a source again: after a restart, after its application was closed,
//! after a monitor was unplugged.
//!
//! The system's ids do not survive any of that, so a source is found by its
//! description ([`OverlaySource`]). The rule everything here follows: **a
//! wrong match shows the wrong window, and a missed match costs one click.**
//! So [`OverlaySource::find_in`] answers only when there is no doubt, and
//! [`OverlaySource::candidates`] ranks everything else for the user to pick.
//!
//! # When there is no doubt
//!
//! - A window: the same application (its key, not its name), the same title
//!   apart from marks that applications add and drop on their own ("3 new
//!   messages", "not saved"), and no second window that fits as well. A title
//!   that is merely similar is never enough: "Invoice 41" and "Invoice 42"
//!   are nearly the same text and are not the same window. Nor are
//!   "(1) Contract" and "(2) Contract": a count may come or go, but two
//!   different ones can be names.
//! - An overlay marked sensitive needs the title letter for letter.
//! - A monitor: the same hardware key, and no second monitor with it.
//! - A source that already had a double when it was described cannot be told
//!   from that double later, so it is never matched.
//! - When only a part of the source is shown, the source must have about the
//!   size it had. In another size the same rectangle is another part, and
//!   could show what it was chosen to leave out.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::engine::overlay::OverlaySource;
use crate::engine::source::{
    CaptureTarget, MonitorInfo, SensitiveText, SourceInfo, SourceList, WindowInfo,
};
use crate::geometry::{Rect, Size};

/// How close a source comes to the one an overlay lost, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum Likeness {
    /// Everything known about the source agrees.
    Same,
    /// The same application with a similar title, or a monitor of the same name.
    Similar,
    /// Another window of the same application.
    SameApp,
    /// Nothing in common but the kind.
    Other,
}

/// A source the user can choose for an overlay that lost its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SourceCandidate {
    pub target: CaptureTarget,
    /// The window's title or the monitor's name.
    pub label: SensitiveText,
    /// Empty for a monitor.
    pub app_name: SensitiveText,
    pub likeness: Likeness,
}

/// What a search has to respect besides the description itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Search<'a> {
    /// The part of the source the overlay shows.
    pub crop: Option<Rect>,
    /// The overlay is marked sensitive.
    pub sensitive: bool,
    /// Sources known not to be the one: windows that were already open when
    /// the source went away.
    pub excluded: &'a BTreeSet<CaptureTarget>,
}

impl OverlaySource {
    /// The one source that is this one beyond doubt, see the module
    /// documentation. `None` when there is none, or any doubt.
    pub(crate) fn find_in(&self, sources: &SourceList, search: Search<'_>) -> Option<SourceInfo> {
        if self.ambiguous || self.stable_key.reveal().is_empty() {
            return None;
        }
        let found = if self.target.is_monitor() {
            let mut same = sources.monitors.iter().filter(|m| self.is_monitor(m));
            let first = same.next()?;
            if same.next().is_some() {
                return None;
            }
            SourceInfo::Monitor(first.clone())
        } else {
            // Doubles are looked for among all windows, the excluded ones
            // and those out of sight too: a window that looks the same and
            // is known to be another one is what makes a third that looks
            // the same doubtful.
            let mut same = sources.all_windows().filter(|w| self.could_be_window(w));
            let first = same.next()?;
            let offered = sources.windows.iter().any(|w| w.id == first.id);
            if same.next().is_some() || !offered || !self.is_window(first) {
                return None;
            }
            if search.sensitive && first.title != self.label {
                return None;
            }
            SourceInfo::Window(first.clone())
        };
        let excluded = search.excluded.contains(&found.target());
        (!excluded && self.keeps_part(&found, search.crop)).then_some(found)
    }

    /// Whether `crop` shows in `found` what it showed in this source.
    pub(crate) fn keeps_part(&self, found: &SourceInfo, crop: Option<Rect>) -> bool {
        let Some(crop) = crop else {
            return true;
        };
        let Some(then) = self.size else {
            return false;
        };
        let now = found.size();
        let about = |a: u32, b: u32| a.abs_diff(b) <= SIZE_TOLERANCE;
        let Some(rest) = visible_part(crop, now) else {
            return false;
        };
        let last = visible_part(crop, then);
        // Some of it may be cut off: about as much as when it was last seen,
        // or up to half of what the user chose.
        let enough = |rest: u32, all: u32, last: Option<u32>| {
            rest >= all.div_ceil(2) || last.is_some_and(|last| rest + SIZE_TOLERANCE >= last)
        };
        about(then.width, now.width)
            && about(then.height, now.height)
            && enough(rest.width, crop.width, last.map(|part| part.width))
            && enough(rest.height, crop.height, last.map(|part| part.height))
    }

    /// Whether another source in the list fits this description as well as
    /// the source itself, which is the one with the id in `target`.
    pub(crate) fn has_double_in(&self, sources: &SourceList) -> bool {
        if self.target.is_monitor() {
            sources
                .monitors
                .iter()
                .any(|m| CaptureTarget::monitor(m.id) != self.target && self.is_monitor(m))
        } else {
            sources
                .all_windows()
                .any(|w| CaptureTarget::window(w.id) != self.target && self.could_be_window(w))
        }
    }

    /// Every source of the same kind, the likeliest first and otherwise in
    /// the order of the list. For the user to choose from.
    pub fn candidates(&self, sources: &SourceList) -> Vec<SourceCandidate> {
        if self.target.is_monitor() {
            let mut all: Vec<SourceCandidate> = sources
                .monitors
                .iter()
                .map(|monitor| SourceCandidate {
                    target: CaptureTarget::monitor(monitor.id),
                    label: monitor.name.as_str().into(),
                    app_name: SensitiveText::default(),
                    likeness: if self.is_monitor(monitor) {
                        Likeness::Same
                    } else if monitor.name == self.label.reveal() {
                        Likeness::Similar
                    } else {
                        Likeness::Other
                    },
                })
                .collect();
            all.sort_by_key(|candidate| candidate.likeness);
            return all;
        }
        let mut all: Vec<(Reverse<u32>, SourceCandidate)> = sources
            .windows
            .iter()
            .map(|window| {
                let (likeness, score) = self.likeness_of(window);
                let candidate = SourceCandidate {
                    target: CaptureTarget::window(window.id),
                    label: window.title.clone(),
                    app_name: window.app_name.clone(),
                    likeness,
                };
                (Reverse(score), candidate)
            })
            .collect();
        all.sort_by_key(|(score, candidate)| (candidate.likeness, *score));
        all.into_iter().map(|(_, candidate)| candidate).collect()
    }

    fn is_monitor(&self, monitor: &MonitorInfo) -> bool {
        let key = self.stable_key.reveal();
        !key.is_empty() && monitor.stable_key == key
    }

    /// Whether the window fits the whole description.
    fn is_window(&self, window: &WindowInfo) -> bool {
        let then = SteadyTitle::of(self.label.reveal());
        let now = SteadyTitle::of(window.title.reveal());
        let same_count = then.counts == now.counts;
        self.could_be_window(window)
            && (same_count || then.counts.is_empty() || now.counts.is_empty())
    }

    /// Whether the window fits the description apart from a count in its
    /// title. Enough to make another window doubtful.
    fn could_be_window(&self, window: &WindowInfo) -> bool {
        let key = self.stable_key.reveal();
        let title = SteadyTitle::of(self.label.reveal()).text;
        !key.is_empty()
            && !title.is_empty()
            && window.app_key.reveal() == key
            && SteadyTitle::of(window.title.reveal()).text == title
    }

    /// How close a window comes, and how alike the titles are in percent.
    fn likeness_of(&self, window: &WindowInfo) -> (Likeness, u32) {
        if self.is_window(window) {
            return (Likeness::Same, 100);
        }
        let (key, name) = (self.stable_key.reveal(), self.app_name.reveal());
        // The name is good enough for a suggestion: an update can move an
        // application to another path, which changes its key.
        let same_app = (!key.is_empty() && window.app_key.reveal() == key)
            || (!name.is_empty() && window.app_name.reveal().eq_ignore_ascii_case(name));
        let score = common_words(self.label.reveal(), window.title.reveal(), name);
        match (same_app, score >= SIMILAR_PERCENT) {
            (true, true) => (Likeness::Similar, score),
            (true, false) => (Likeness::SameApp, score),
            (false, _) => (Likeness::Other, score),
        }
    }
}

/// How alike two titles must be to be listed as similar, in percent.
const SIMILAR_PERCENT: u32 = 50;

/// What can be seen of `crop` in a source of this size. A narrow rest at the
/// edge does not count: a picture can lack a border that is listed, and where
/// a crop lies outside the picture all of the source is shown.
pub(crate) fn visible_part(crop: Rect, size: Size) -> Option<Rect> {
    let rest = crop.clamped_to(Rect::new(0, 0, size.width, size.height))?;
    let enough = |rest: u32, all: u32| rest == all || rest > SIZE_TOLERANCE;
    (enough(rest.width, crop.width) && enough(rest.height, crop.height)).then_some(rest)
}

/// How much a source may differ in size, in pixels, for a crop to mean the
/// same area. The listed size of a window and that of its picture are not
/// always the same: one can include a border the other leaves out.
const SIZE_TOLERANCE: u32 = 32;

/// Whether the shown part lies inside the source as it is now.
pub(crate) fn holds(source: &SourceInfo, crop: Option<Rect>) -> bool {
    let size = source.size();
    let bounds = Rect::new(0, 0, size.width, size.height);
    crop.is_none_or(|crop| crop.clamped_to(bounds) == Some(crop))
}

/// A title without what applications add and drop on their own while the
/// window stays the same: a count of new messages in front, a mark for
/// unsaved changes at either end, characters that cannot be seen, and
/// different spacing.
struct SteadyTitle {
    text: String,
    /// The counts that were left out.
    counts: Vec<String>,
}

impl SteadyTitle {
    fn of(title: &str) -> Self {
        let visible: String = title.chars().filter(|c| !is_invisible(*c)).collect();
        let mut text = visible.trim();
        let mut counts = Vec::new();
        loop {
            let before = text;
            text = text.trim_start_matches(UNSAVED_MARKS).trim_start();
            text = text.trim_end_matches('*').trim_end();
            if let Some((count, rest)) = split_count(text) {
                counts.push(count.to_owned());
                text = rest;
            }
            if text == before {
                break;
            }
        }
        Self {
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            counts,
        }
    }
}

/// Marks editors put in front of the title of a file with unsaved changes.
const UNSAVED_MARKS: [char; 3] = ['*', '●', '•'];

/// Characters some applications put into titles that show nothing.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{feff}')
}

/// "(3) Inbox" as the count and the rest. A title that is only a count is
/// not split.
fn split_count(title: &str) -> Option<(&str, &str)> {
    let (shown, rest) = title.strip_prefix('(')?.split_once(')')?;
    let count = shown.strip_suffix('+').unwrap_or(shown);
    // A longer number, such as a year, is part of the name.
    let is_count = (1..=3).contains(&count.len()) && count.chars().all(|c| c.is_ascii_digit());
    // Something like "(1)notes" is a name, not a count before a name.
    let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
    (is_count && !rest.is_empty()).then_some((shown, rest))
}

/// How many of the words of two titles are in both, in percent. The
/// application's own name says nothing about the window and is left out.
fn common_words(a: &str, b: &str, app_name: &str) -> u32 {
    let app: BTreeSet<String> = words(app_name).collect();
    let set = |title: &str| -> BTreeSet<String> {
        words(title).filter(|word| !app.contains(word)).collect()
    };
    let (a, b) = (set(a), set(b));
    let total = a.len() + b.len();
    if total == 0 {
        return 0;
    }
    (200 * a.intersection(&b).count() / total) as u32
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: &str = r"C:\Apps\chrome.exe";

    fn window(id: u64, title: &str, key: &str) -> WindowInfo {
        WindowInfo {
            id,
            title: title.into(),
            app_name: "chrome".into(),
            app_key: key.into(),
            bounds: Rect::new(0, 0, 1200, 800),
            minimized: false,
        }
    }

    fn monitor(id: u64, name: &str, key: &str) -> MonitorInfo {
        MonitorInfo {
            id,
            name: name.into(),
            stable_key: key.into(),
            bounds: Rect::new(0, 0, 1920, 1080),
            scale_percent: 100,
            primary: id == 1,
        }
    }

    fn windows(windows: impl IntoIterator<Item = WindowInfo>) -> SourceList {
        SourceList {
            monitors: Vec::new(),
            windows: windows.into_iter().collect(),
            ..SourceList::default()
        }
    }

    /// A saved description of a window that had id 1 in an earlier run.
    fn saved(title: &str) -> OverlaySource {
        (&SourceInfo::Window(window(1, title, CHROME))).into()
    }

    fn find(source: &OverlaySource, sources: &SourceList) -> Option<u64> {
        find_with(source, sources, None, false, &BTreeSet::new())
    }

    fn find_with(
        source: &OverlaySource,
        sources: &SourceList,
        crop: Option<Rect>,
        sensitive: bool,
        excluded: &BTreeSet<CaptureTarget>,
    ) -> Option<u64> {
        let search = Search {
            crop,
            sensitive,
            excluded,
        };
        match source.find_in(sources, search)?.target() {
            CaptureTarget::Monitor { id } | CaptureTarget::Window { id } => Some(id),
        }
    }

    #[test]
    fn the_same_window_is_found_under_its_new_id() {
        let list = windows([
            window(70, "Bank - Google Chrome", CHROME),
            window(71, "Tutorial - Google Chrome", CHROME),
        ]);
        assert_eq!(find(&saved("Tutorial - Google Chrome"), &list), Some(71));
    }

    #[test]
    fn the_old_id_counts_for_nothing() {
        // The system gave the saved id to another window of the application.
        let list = windows([window(1, "Bank - Google Chrome", CHROME)]);
        assert_eq!(find(&saved("Tutorial - Google Chrome"), &list), None);
    }

    #[test]
    fn a_similar_title_is_never_enough() {
        for (then, now) in [
            ("Invoice 41 - Google Chrome", "Invoice 42 - Google Chrome"),
            ("Chat with Anna", "Chat with Anne"),
            ("Tutorial - Google Chrome", "Google Chrome"),
            ("Google Chrome", "Bank - Google Chrome"),
            ("Report", "report"),
            ("Report.pdf", "Report.pdf (2)"),
            ("", ""),
            ("(3)", "(4)"),
            ("(1) Contract", "(2) Contract"),
            ("(12) Inbox", "(99+) Inbox"),
            ("(2023) Annual report", "(2024) Annual report"),
            ("(2024) Annual report", "Annual report"),
            ("*", "*"),
        ] {
            assert_eq!(
                find(&saved(then), &windows([window(9, now, CHROME)])),
                None,
                "{then:?} was taken for {now:?}"
            );
        }
    }

    #[test]
    fn marks_that_come_and_go_do_not_hide_a_window() {
        for (then, now) in [
            ("Inbox - Google Chrome", "(3) Inbox - Google Chrome"),
            ("(12) Inbox", "Inbox"),
            ("Inbox", "(99+) Inbox"),
            ("(12) Inbox", "* (12) Inbox"),
            ("notes.txt - Notepad", "*notes.txt - Notepad"),
            ("main.rs - Code", "● main.rs - Code"),
            ("photo.psd", "photo.psd *"),
            ("News - Microsoft Edge", "News - Microsoft\u{200b} Edge"),
            ("A  B", " A B "),
        ] {
            let list = windows([window(9, now, CHROME)]);
            assert_eq!(find(&saved(then), &list), Some(9), "{then:?} / {now:?}");
        }
    }

    #[test]
    fn a_sensitive_overlay_needs_the_title_letter_for_letter() {
        let source = saved("Inbox - Google Chrome");
        let marked = windows([window(9, "(3) Inbox - Google Chrome", CHROME)]);
        let exact = windows([window(9, "Inbox - Google Chrome", CHROME)]);
        let none = BTreeSet::new();
        assert_eq!(find_with(&source, &marked, None, true, &none), None);
        assert_eq!(find_with(&source, &exact, None, true, &none), Some(9));
    }

    #[test]
    fn another_application_with_the_same_title_is_not_a_match() {
        let list = windows([window(9, "Tutorial", r"C:\Other\chrome.exe")]);
        assert_eq!(find(&saved("Tutorial"), &list), None);
        // Nor is one the system says nothing about, on either side.
        let list = windows([window(9, "Tutorial", "")]);
        assert_eq!(find(&saved("Tutorial"), &list), None);
        let mut unknown = saved("Tutorial");
        unknown.stable_key = SensitiveText::default();
        assert_eq!(find(&unknown, &list), None);
    }

    #[test]
    fn two_windows_that_fit_are_a_question_for_the_user() {
        let list = windows([
            window(8, "Untitled", CHROME),
            window(9, "*Untitled", CHROME),
        ]);
        assert_eq!(find(&saved("Untitled"), &list), None);
        // Knowing that one of them is not it does not make the other it.
        let excluded = BTreeSet::from([CaptureTarget::window(8)]);
        assert_eq!(
            find_with(&saved("Untitled"), &list, None, false, &excluded),
            None
        );
    }

    #[test]
    fn a_source_that_had_a_double_is_never_matched() {
        let source = saved("Untitled");
        let then = windows([window(1, "Untitled", CHROME), window(2, "Untitled", CHROME)]);
        assert!(source.has_double_in(&then));
        assert!(!source.has_double_in(&windows([window(1, "Untitled", CHROME)])));

        let marked = OverlaySource {
            ambiguous: true,
            ..source
        };
        let now = windows([window(9, "Untitled", CHROME)]);
        assert_eq!(find(&marked, &now), None);
        assert_eq!(marked.candidates(&now)[0].likeness, Likeness::Same);
    }

    #[test]
    fn a_window_known_to_be_another_one_is_not_taken() {
        let list = windows([window(9, "Tutorial", CHROME)]);
        let excluded = BTreeSet::from([CaptureTarget::window(9)]);
        assert_eq!(
            find_with(&saved("Tutorial"), &list, None, false, &excluded),
            None
        );
    }

    #[test]
    fn the_shown_part_must_be_in_what_was_found() {
        let fits = |width, crop| {
            let mut found = window(9, "Tutorial", CHROME);
            found.bounds.width = width;
            find_with(
                &saved("Tutorial"),
                &windows([found]),
                Some(crop),
                false,
                &BTreeSet::new(),
            )
        };
        let edge = Rect::new(1000, 0, 200, 100);
        assert_eq!(fits(1200, Rect::new(0, 0, 1200, 800)), Some(9));
        assert_eq!(fits(1200, edge), Some(9));
        assert_eq!(fits(1160, edge), None);
        // The window can come back a little smaller, but not so that hardly
        // anything is left of a small part.
        assert_eq!(fits(1180, edge), Some(9));
        assert_eq!(fits(1180, Rect::new(1160, 0, 24, 24)), None);
        assert_eq!(fits(1180, Rect::new(1190, 0, 10, 10)), None);
        // What was cut off when it was last seen is no reason, more is.
        assert_eq!(fits(1200, Rect::new(1000, 0, 900, 100)), Some(9));
        assert_eq!(fits(1198, Rect::new(1000, 0, 900, 100)), Some(9));
        assert_eq!(fits(1160, Rect::new(1000, 0, 900, 100)), None);
        // So little may be a border that the picture lacks.
        assert_eq!(fits(1200, Rect::new(1168, 0, 64, 100)), None);
        assert_eq!(fits(1200, Rect::new(5000, 0, 10, 10)), None);
        // All of it is there again.
        assert_eq!(fits(1230, Rect::new(1202, 0, 24, 24)), Some(9));
    }

    #[test]
    fn a_monitor_is_found_by_its_hardware_key_alone() {
        let source: OverlaySource =
            (&SourceInfo::Monitor(monitor(1, "Display 1", "dell-7"))).into();
        let list = |monitors: Vec<MonitorInfo>| SourceList {
            monitors,
            windows: Vec::new(),
            ..SourceList::default()
        };
        // It came back second, under another name.
        let moved = list(vec![
            monitor(1, "Display 1", "lg-2"),
            monitor(2, "Display 2", "dell-7"),
        ]);
        assert_eq!(find(&source, &moved), Some(2));
        // The name and the place in the list belong to another monitor now.
        let replaced = list(vec![monitor(1, "Display 1", "lg-2")]);
        assert_eq!(find(&source, &replaced), None);
        // Two of a kind that cannot be told apart.
        let twins = list(vec![
            monitor(1, "Display 1", "dell-7"),
            monitor(2, "Display 2", "dell-7"),
        ]);
        assert_eq!(find(&source, &twins), None);
        assert!(source.has_double_in(&twins));
        // A monitor that does not identify itself.
        let nameless: OverlaySource = (&SourceInfo::Monitor(monitor(1, "Display 1", ""))).into();
        assert_eq!(
            find(&nameless, &list(vec![monitor(1, "Display 1", "")])),
            None
        );
    }

    #[test]
    fn candidates_come_with_the_likeliest_first() {
        let mut other = window(1, "Quarterly report - Google Chrome", "mail");
        other.app_name = "Mail".into();
        let mut moved = window(5, "Weather - Google Chrome", r"D:\New\chrome.exe");
        moved.app_name = "Chrome".into();
        let list = windows([
            other,
            window(2, "Bank - Google Chrome", CHROME),
            window(3, "Quarterly report 2026 - Google Chrome", CHROME),
            window(4, "Quarterly report draft of May - Google Chrome", CHROME),
            moved,
        ]);
        let ranked: Vec<(u64, Likeness)> = saved("Quarterly report - Google Chrome")
            .candidates(&list)
            .into_iter()
            .map(|candidate| match candidate.target {
                CaptureTarget::Window { id } | CaptureTarget::Monitor { id } => {
                    (id, candidate.likeness)
                }
            })
            .collect();
        assert_eq!(
            ranked,
            [
                (3, Likeness::Similar),
                (4, Likeness::Similar),
                (2, Likeness::SameApp),
                (5, Likeness::SameApp),
                (1, Likeness::Other),
            ]
        );
    }

    #[test]
    fn monitors_are_only_offered_for_a_monitor() {
        let source: OverlaySource = (&SourceInfo::Monitor(monitor(1, "Display 1", "a"))).into();
        let list = SourceList {
            monitors: vec![
                monitor(1, "Display 3", "c"),
                monitor(2, "Display 1", "b"),
                monitor(3, "Display 2", "a"),
            ],
            windows: vec![window(9, "Display 1", CHROME)],
            ..SourceList::default()
        };
        let ranked: Vec<Likeness> = source
            .candidates(&list)
            .iter()
            .map(|candidate| candidate.likeness)
            .collect();
        assert_eq!(ranked, [Likeness::Same, Likeness::Similar, Likeness::Other]);
    }
}
