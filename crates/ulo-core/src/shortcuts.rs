//! Global keyboard shortcuts: how a key combination is spelled, which
//! actions exist, their default keys, and the rules for assigning them.
//!
//! Registering a combination with the operating system is the app shell's
//! job. Everything that can be decided without the system lives here, so it
//! is tested once and behaves the same on Windows and macOS.
//!
//! # Spelling
//!
//! An [`Accelerator`] is written as its modifiers in the fixed order `Ctrl`,
//! `Alt`, `Shift`, `Meta`, then one key, joined by `+`: `Ctrl+Alt+Shift+H`.
//! `Meta` is the Windows key or Command. Keys are named after their physical
//! position on a US keyboard, so a shortcut does not move with the keyboard
//! language. The frontend (`src/lib/shortcut.ts`) writes the same spelling.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::engine::OverlayId;

/// Name of the event that carries every shortcut (`ShortcutInfo[]`) to the
/// frontend after any of them changed.
pub const SHORTCUTS_CHANGED_EVENT: &str = "shortcuts:changed";

/// Name of the event that carries a registered combination (its canonical
/// spelling) to the shortcut editor when it was pressed while the editor
/// records.
pub const SHORTCUT_RECORDED_EVENT: &str = "shortcuts:recorded";

/// A key that can end a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    /// `A` to `Z`, stored in upper case.
    Letter(char),
    /// `0` to `9` in the number row.
    Digit(u8),
    /// `F1` to `F24`.
    Function(u8),
    Named(NamedKey),
}

macro_rules! named_keys {
    ($( $variant:ident = $text:literal ),+ $(,)?) => {
        /// Keys with a name of their own. The text is how the key is spelled
        /// in an accelerator.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum NamedKey {
            $( $variant, )+
        }

        impl NamedKey {
            pub const ALL: &'static [NamedKey] = &[ $( NamedKey::$variant, )+ ];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $( NamedKey::$variant => $text, )+
                }
            }
        }
    };
}

named_keys! {
    Space = "Space",
    Enter = "Enter",
    Backspace = "Backspace",
    Delete = "Delete",
    Insert = "Insert",
    Home = "Home",
    End = "End",
    PageUp = "PageUp",
    PageDown = "PageDown",
    Up = "Up",
    Down = "Down",
    Left = "Left",
    Right = "Right",
    Minus = "-",
    Equal = "=",
    BracketLeft = "[",
    BracketRight = "]",
    Backslash = "\\",
    Semicolon = ";",
    Quote = "'",
    Comma = ",",
    Period = ".",
    Slash = "/",
    Backquote = "`",
}

impl Key {
    fn parse(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        if let (Some(only), None) = (chars.next(), chars.next()) {
            if only.is_ascii_alphabetic() {
                return Some(Self::Letter(only.to_ascii_uppercase()));
            }
            if let Some(digit) = only.to_digit(10) {
                return Some(Self::Digit(digit as u8));
            }
        }
        if let Some(number) = text.strip_prefix(['F', 'f'])
            && !number.starts_with('0')
            && let Ok(number) = number.parse::<u8>()
            && (1..=24).contains(&number)
        {
            return Some(Self::Function(number));
        }
        NamedKey::ALL
            .iter()
            .find(|named| named.as_str().eq_ignore_ascii_case(text))
            .map(|named| Self::Named(*named))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Letter(letter) => write!(f, "{letter}"),
            Self::Digit(digit) => write!(f, "{digit}"),
            Self::Function(number) => write!(f, "F{number}"),
            Self::Named(named) => f.write_str(named.as_str()),
        }
    }
}

/// Why a text is not an accelerator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AcceleratorError {
    #[error("The shortcut is empty.")]
    Empty,
    #[error("The shortcut names a key that cannot be used.")]
    UnknownKey,
    #[error("The shortcut names the same modifier twice.")]
    RepeatedModifier,
    /// A global shortcut on a plain or Shift-only key would take that key
    /// away from typing in every application.
    #[error("Use at least Ctrl, Alt or the system key with another key.")]
    NeedsModifier,
}

/// One key combination, always in its canonical spelling when written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Accelerator {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Windows key or Command.
    pub meta: bool,
    pub key: Key,
}

impl Accelerator {
    /// Ctrl+Alt+Shift (Control+Option+Shift on macOS) with `key`: the
    /// combination the defaults use, because other programs rarely take it.
    const fn default_with(key: Key) -> Self {
        Self {
            ctrl: true,
            alt: true,
            shift: true,
            meta: false,
            key,
        }
    }
}

impl FromStr for Accelerator {
    type Err = AcceleratorError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.trim().is_empty() {
            return Err(AcceleratorError::Empty);
        }
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        // The key is the last part. No key is spelled "+", so an empty last
        // part ("Ctrl+") is a missing key.
        let key = parts.pop().ok_or(AcceleratorError::Empty)?;
        let key = Key::parse(key).ok_or(AcceleratorError::UnknownKey)?;

        let mut accelerator = Self {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key,
        };
        for part in parts {
            let flag = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut accelerator.ctrl,
                "alt" | "option" => &mut accelerator.alt,
                "shift" => &mut accelerator.shift,
                "meta" | "cmd" | "command" | "super" | "win" => &mut accelerator.meta,
                _ => return Err(AcceleratorError::UnknownKey),
            };
            if *flag {
                return Err(AcceleratorError::RepeatedModifier);
            }
            *flag = true;
        }
        let strong_modifier = accelerator.ctrl || accelerator.alt || accelerator.meta;
        if !strong_modifier && !matches!(key, Key::Function(_)) {
            return Err(AcceleratorError::NeedsModifier);
        }
        Ok(accelerator)
    }
}

impl fmt::Display for Accelerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.meta, "Meta"),
        ] {
            if held {
                write!(f, "{name}+")?;
            }
        }
        write!(f, "{}", self.key)
    }
}

/// Something a global shortcut can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutAction {
    /// Turns click-through off everywhere and hides every overlay. Listed
    /// first so it wins when two actions claim one combination.
    Emergency,
    /// Hides every overlay, or brings back the ones it hid.
    ToggleAll,
    /// Opens the capture selector.
    NewCapture,
    /// Click-through on or off for the overlay under the pointer.
    ToggleClickThrough,
    /// Freeze or resume for the overlay under the pointer.
    ToggleFreeze,
    /// Hides or shows one overlay.
    ToggleOverlay(OverlayId),
}

impl ShortcutAction {
    /// The actions that always exist, in the order the screen lists them.
    pub const GLOBAL: [Self; 5] = [
        Self::Emergency,
        Self::ToggleAll,
        Self::NewCapture,
        Self::ToggleClickThrough,
        Self::ToggleFreeze,
    ];

    /// The name the action has in the database and in the frontend.
    pub fn id(self) -> String {
        match self {
            Self::Emergency => "emergency".into(),
            Self::ToggleAll => "toggleAll".into(),
            Self::NewCapture => "newCapture".into(),
            Self::ToggleClickThrough => "toggleClickThrough".into(),
            Self::ToggleFreeze => "toggleFreeze".into(),
            Self::ToggleOverlay(overlay) => format!("overlay:{}:toggle", overlay.0),
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        if let Some(action) = Self::GLOBAL.into_iter().find(|action| action.id() == id) {
            return Some(action);
        }
        let number = id.strip_prefix("overlay:")?.strip_suffix(":toggle")?;
        // Only the spelling `id` produces: "overlay:+1:toggle" is not a name.
        let overlay: u32 = number.parse().ok()?;
        (overlay.to_string() == number).then_some(Self::ToggleOverlay(OverlayId(overlay)))
    }

    /// The combination the action has until the user chooses another.
    /// An overlay's own shortcut has none.
    pub const fn default_accelerator(self) -> Option<Accelerator> {
        let key = match self {
            Self::Emergency => Key::Named(NamedKey::Backspace),
            Self::ToggleAll => Key::Letter('H'),
            Self::NewCapture => Key::Letter('N'),
            Self::ToggleClickThrough => Key::Letter('T'),
            Self::ToggleFreeze => Key::Letter('F'),
            Self::ToggleOverlay(_) => return None,
        };
        Some(Accelerator::default_with(key))
    }
}

/// A change to the shortcuts that was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ShortcutError {
    /// Another action has the combination, and the caller did not ask to
    /// take it over.
    #[error("That shortcut is already used by another action.")]
    Taken { holder: ShortcutAction },
    /// The combination belongs to the emergency action, which never gives
    /// its shortcut up: it is the way out of click-through.
    #[error("That shortcut belongs to Emergency recovery. Choose another one.")]
    HeldByEmergency,
    #[error("The emergency shortcut can be changed but not removed.")]
    EmergencyRequired,
}

/// What must be written to the database for a change that was accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredChange {
    /// The user's choice for the action: a combination, or `None` for off.
    Set(ShortcutAction, Option<Accelerator>),
    /// The action has no stored choice any more and uses its default.
    Forget(ShortcutAction),
}

/// Which combination every action has. This is the single place that
/// decides conflicts; the database's own uniqueness rule is only a net
/// under it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutMap {
    /// Every action the map knows, with `None` for one that is turned off.
    /// A global action is always present.
    bindings: BTreeMap<ShortcutAction, Option<Accelerator>>,
}

impl ShortcutMap {
    /// The map with every default and nothing chosen by the user.
    pub fn with_defaults() -> Self {
        Self::from_stored(std::iter::empty())
    }

    /// Builds the map from the stored choices; an action without one gets
    /// its default. Choices are taken in the order of [`ShortcutAction`], so
    /// the emergency action comes first, and stored choices come before the
    /// defaults of other actions. A combination that is already taken is not
    /// given out twice: the later action is left without a shortcut. That can
    /// only happen when a newer version brings a default the user had already
    /// given to something else.
    pub fn from_stored(
        stored: impl IntoIterator<Item = (ShortcutAction, Option<Accelerator>)>,
    ) -> Self {
        let stored: BTreeMap<_, _> = stored.into_iter().collect();
        let mut map = Self::default();

        let emergency = ShortcutAction::Emergency;
        let emergency_keys = stored
            .get(&emergency)
            .copied()
            .flatten()
            .or(emergency.default_accelerator());
        map.bindings.insert(emergency, emergency_keys);

        for (action, accelerator) in &stored {
            if *action != emergency {
                map.insert_if_free(*action, *accelerator);
            }
        }
        for action in ShortcutAction::GLOBAL {
            if !map.bindings.contains_key(&action) {
                map.insert_if_free(action, action.default_accelerator());
            }
        }
        map
    }

    fn insert_if_free(&mut self, action: ShortcutAction, accelerator: Option<Accelerator>) {
        let accelerator = accelerator.filter(|wanted| self.holder(*wanted).is_none());
        self.bindings.insert(action, accelerator);
    }

    /// Every action with its combination: the global ones first, then the
    /// overlays in the order of their ids.
    pub fn bindings(&self) -> impl Iterator<Item = (ShortcutAction, Option<Accelerator>)> + '_ {
        self.bindings
            .iter()
            .map(|(action, accelerator)| (*action, *accelerator))
    }

    pub fn accelerator(&self, action: ShortcutAction) -> Option<Accelerator> {
        self.bindings.get(&action).copied().flatten()
    }

    /// The action a combination belongs to.
    pub fn holder(&self, accelerator: Accelerator) -> Option<ShortcutAction> {
        self.bindings
            .iter()
            .find(|(_, held)| **held == Some(accelerator))
            .map(|(action, _)| *action)
    }

    /// Every combination in use.
    pub fn accelerators(&self) -> impl Iterator<Item = Accelerator> + '_ {
        self.bindings.values().copied().flatten()
    }

    /// Gives `action` the combination, or turns its shortcut off with
    /// `None`. When another action has the combination, `take_over` decides:
    /// with it that action loses its shortcut, without it the change is
    /// refused. Returns what to store. A refused change leaves the map as it
    /// was.
    pub fn assign(
        &mut self,
        action: ShortcutAction,
        accelerator: Option<Accelerator>,
        take_over: bool,
    ) -> Result<Vec<StoredChange>, ShortcutError> {
        let Some(wanted) = accelerator else {
            if action == ShortcutAction::Emergency {
                return Err(ShortcutError::EmergencyRequired);
            }
            return Ok(self.turn_off(action));
        };

        let mut changes = Vec::new();
        match self.holder(wanted) {
            Some(holder) if holder == action => {}
            Some(ShortcutAction::Emergency) => return Err(ShortcutError::HeldByEmergency),
            Some(holder) if take_over => changes.extend(self.turn_off(holder)),
            Some(holder) => return Err(ShortcutError::Taken { holder }),
            None => {}
        }
        self.bindings.insert(action, Some(wanted));
        changes.push(StoredChange::Set(action, Some(wanted)));
        Ok(changes)
    }

    fn turn_off(&mut self, action: ShortcutAction) -> Vec<StoredChange> {
        if matches!(action, ShortcutAction::ToggleOverlay(_)) {
            // An overlay's shortcut has no default to hide, so nothing is kept.
            self.bindings.remove(&action);
            vec![StoredChange::Forget(action)]
        } else {
            self.bindings.insert(action, None);
            vec![StoredChange::Set(action, None)]
        }
    }

    /// Puts `action` back to its default. Refused when another action has
    /// taken that combination in the meantime.
    pub fn reset(&mut self, action: ShortcutAction) -> Result<Vec<StoredChange>, ShortcutError> {
        let default = action.default_accelerator();
        if let Some(wanted) = default
            && let Some(holder) = self.holder(wanted)
            && holder != action
        {
            return Err(ShortcutError::Taken { holder });
        }
        if matches!(action, ShortcutAction::ToggleOverlay(_)) {
            self.bindings.remove(&action);
        } else {
            self.bindings.insert(action, default);
        }
        Ok(vec![StoredChange::Forget(action)])
    }

    /// Drops the shortcuts of overlays that are not in `existing`. Returns
    /// the actions that were dropped.
    pub fn retain_overlays(&mut self, existing: &[OverlayId]) -> Vec<ShortcutAction> {
        let gone: Vec<ShortcutAction> = self
            .bindings
            .keys()
            .filter(|action| match action {
                ShortcutAction::ToggleOverlay(overlay) => !existing.contains(overlay),
                _ => false,
            })
            .copied()
            .collect();
        for action in &gone {
            self.bindings.remove(action);
        }
        gone
    }
}

/// Whether a shortcut works right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum ShortcutStatus {
    /// Pressing the combination runs the action.
    Active,
    /// The action has no shortcut.
    Off,
    /// The system refused the combination, usually because another program
    /// has it. The action keeps it and it is tried again at the next start.
    Unavailable,
}

/// One row of the shortcuts screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutInfo {
    /// `emergency`, `toggleAll`, `newCapture`, `toggleClickThrough`,
    /// `toggleFreeze`, or `overlay:<id>:toggle` for one overlay.
    pub action: String,
    /// The combination, such as `Ctrl+Alt+Shift+H`, or `null` when off.
    pub accelerator: Option<String>,
    /// What "reset" would give the action. `null` for an overlay.
    pub default_accelerator: Option<String>,
    pub status: ShortcutStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Accelerator {
        text.parse().expect("valid accelerator")
    }

    const OVERLAY: ShortcutAction = ShortcutAction::ToggleOverlay(OverlayId(3));

    #[test]
    fn canonical_spellings_round_trip() {
        for text in [
            "Ctrl+Alt+Shift+H",
            "Ctrl+Alt+Shift+Backspace",
            "Ctrl+Alt+Shift+Meta+0",
            "Alt+9",
            "Meta+Space",
            "F1",
            "Shift+F24",
            "Ctrl+-",
            "Ctrl+=",
            "Ctrl+[",
            "Ctrl+]",
            "Ctrl+\\",
            "Ctrl+;",
            "Ctrl+'",
            "Ctrl+,",
            "Ctrl+.",
            "Ctrl+/",
            "Ctrl+`",
            "Alt+PageDown",
            "Ctrl+Up",
        ] {
            assert_eq!(keys(text).to_string(), text);
        }
    }

    #[test]
    fn every_named_key_parses_back_to_itself() {
        for named in NamedKey::ALL {
            let accelerator = Accelerator::default_with(Key::Named(*named));
            assert_eq!(keys(&accelerator.to_string()), accelerator);
        }
    }

    #[test]
    fn other_spellings_are_brought_to_the_canonical_one() {
        assert_eq!(keys("shift+ctrl+h").to_string(), "Ctrl+Shift+H");
        assert_eq!(keys("Cmd+Option+f5").to_string(), "Alt+Meta+F5");
        assert_eq!(
            keys(" Control + Win + space ").to_string(),
            "Ctrl+Meta+Space"
        );
        assert_eq!(keys("Meta+Alt+Shift+Ctrl+z"), keys("Ctrl+Alt+Shift+Meta+Z"));
    }

    #[test]
    fn what_is_not_a_shortcut_is_rejected() {
        use AcceleratorError::*;
        for (text, error) in [
            ("", Empty),
            ("   ", Empty),
            ("Ctrl+", UnknownKey),
            ("Ctrl", UnknownKey),
            ("Ctrl+Alt", UnknownKey),
            ("Ctrl+Escape", UnknownKey),
            ("Ctrl+Tab", UnknownKey),
            ("Ctrl+F0", UnknownKey),
            ("Ctrl+F01", UnknownKey),
            ("Ctrl+F25", UnknownKey),
            ("Ctrl+HH", UnknownKey),
            ("Ctrl+é", UnknownKey),
            ("Hyper+H", UnknownKey),
            ("H+Ctrl", UnknownKey),
            ("Ctrl+H+J", UnknownKey),
            ("Ctrl++", UnknownKey),
            ("Ctrl+Control+H", RepeatedModifier),
            ("Meta+Win+H", RepeatedModifier),
            ("H", NeedsModifier),
            ("Shift+H", NeedsModifier),
            ("Space", NeedsModifier),
            ("Shift+1", NeedsModifier),
        ] {
            assert_eq!(text.parse::<Accelerator>(), Err(error), "{text:?}");
        }
    }

    #[test]
    fn action_names_round_trip_and_strange_ones_are_unknown() {
        for action in ShortcutAction::GLOBAL.into_iter().chain([OVERLAY]) {
            assert_eq!(ShortcutAction::from_id(&action.id()), Some(action));
        }
        assert_eq!(OVERLAY.id(), "overlay:3:toggle");
        for id in [
            "",
            "Emergency",
            "overlay:3",
            "overlay::toggle",
            "overlay:-1:toggle",
            "overlay:+1:toggle",
            "overlay:01:toggle",
            "overlay:3:toggle ",
            "overlay:99999999999:toggle",
        ] {
            assert_eq!(ShortcutAction::from_id(id), None, "{id:?}");
        }
    }

    #[test]
    fn the_defaults_are_distinct_and_valid() {
        let map = ShortcutMap::with_defaults();
        let all: Vec<_> = map.bindings().collect();
        assert_eq!(all.len(), ShortcutAction::GLOBAL.len());
        for (action, accelerator) in all {
            let accelerator = accelerator.expect("every global action has a default");
            assert_eq!(Some(accelerator), action.default_accelerator());
            // Each default survives its own spelling rules.
            assert_eq!(keys(&accelerator.to_string()), accelerator);
            assert_eq!(map.holder(accelerator), Some(action));
        }
        assert_eq!(
            map.accelerator(ShortcutAction::Emergency),
            Some(keys("Ctrl+Alt+Shift+Backspace"))
        );
        assert_eq!(OVERLAY.default_accelerator(), None);
    }

    #[test]
    fn a_taken_combination_is_refused_unless_it_is_taken_over() {
        let mut map = ShortcutMap::with_defaults();
        let wanted = keys("Ctrl+Alt+Shift+H");
        let before = map.clone();

        assert_eq!(
            map.assign(ShortcutAction::NewCapture, Some(wanted), false),
            Err(ShortcutError::Taken {
                holder: ShortcutAction::ToggleAll
            })
        );
        assert_eq!(map, before, "a refused change changes nothing");

        let changes = map
            .assign(ShortcutAction::NewCapture, Some(wanted), true)
            .expect("taken over");
        assert_eq!(
            changes,
            [
                StoredChange::Set(ShortcutAction::ToggleAll, None),
                StoredChange::Set(ShortcutAction::NewCapture, Some(wanted)),
            ],
            "the holder is freed before the combination is stored again"
        );
        assert_eq!(map.accelerator(ShortcutAction::ToggleAll), None);
        assert_eq!(map.holder(wanted), Some(ShortcutAction::NewCapture));
    }

    #[test]
    fn assigning_an_action_its_own_combination_is_not_a_conflict() {
        let mut map = ShortcutMap::with_defaults();
        let own = keys("Ctrl+Alt+Shift+H");
        assert_eq!(
            map.assign(ShortcutAction::ToggleAll, Some(own), false),
            Ok(vec![StoredChange::Set(
                ShortcutAction::ToggleAll,
                Some(own)
            )])
        );
    }

    #[test]
    fn the_emergency_shortcut_cannot_be_taken_or_removed() {
        let mut map = ShortcutMap::with_defaults();
        let before = map.clone();
        let emergency = keys("Ctrl+Alt+Shift+Backspace");

        for take_over in [false, true] {
            assert_eq!(
                map.assign(ShortcutAction::ToggleAll, Some(emergency), take_over),
                Err(ShortcutError::HeldByEmergency)
            );
            assert_eq!(
                map.assign(OVERLAY, Some(emergency), take_over),
                Err(ShortcutError::HeldByEmergency)
            );
        }
        assert_eq!(
            map.assign(ShortcutAction::Emergency, None, true),
            Err(ShortcutError::EmergencyRequired)
        );
        assert_eq!(map, before);

        // It can move, and it can take another action's combination.
        let changes = map
            .assign(
                ShortcutAction::Emergency,
                Some(keys("Ctrl+Alt+Shift+H")),
                true,
            )
            .expect("moved");
        assert_eq!(changes.len(), 2);
        assert_eq!(map.accelerator(ShortcutAction::ToggleAll), None);
        assert_eq!(
            map.holder(keys("Ctrl+Alt+Shift+H")),
            Some(ShortcutAction::Emergency)
        );
        assert_eq!(map.holder(emergency), None, "the old one is free again");
    }

    #[test]
    fn turning_off_keeps_a_global_action_listed_and_forgets_an_overlay() {
        let mut map = ShortcutMap::with_defaults();
        assert_eq!(
            map.assign(ShortcutAction::ToggleFreeze, None, false),
            Ok(vec![StoredChange::Set(ShortcutAction::ToggleFreeze, None)])
        );
        assert!(
            map.bindings()
                .any(|binding| binding == (ShortcutAction::ToggleFreeze, None))
        );

        map.assign(OVERLAY, Some(keys("Alt+1")), false)
            .expect("set");
        assert_eq!(
            map.assign(OVERLAY, None, false),
            Ok(vec![StoredChange::Forget(OVERLAY)])
        );
        assert!(map.bindings().all(|(action, _)| action != OVERLAY));
    }

    #[test]
    fn taking_over_an_overlay_shortcut_forgets_it() {
        let mut map = ShortcutMap::with_defaults();
        let wanted = keys("Alt+1");
        map.assign(OVERLAY, Some(wanted), false).expect("set");
        assert_eq!(
            map.assign(ShortcutAction::ToggleAll, Some(wanted), true),
            Ok(vec![
                StoredChange::Forget(OVERLAY),
                StoredChange::Set(ShortcutAction::ToggleAll, Some(wanted)),
            ])
        );
    }

    #[test]
    fn reset_returns_the_default_unless_someone_took_it() {
        let mut map = ShortcutMap::with_defaults();
        let default = keys("Ctrl+Alt+Shift+H");
        map.assign(ShortcutAction::ToggleAll, Some(keys("F9")), false)
            .expect("changed");
        assert_eq!(
            map.reset(ShortcutAction::ToggleAll),
            Ok(vec![StoredChange::Forget(ShortcutAction::ToggleAll)])
        );
        assert_eq!(map.accelerator(ShortcutAction::ToggleAll), Some(default));

        map.assign(ShortcutAction::ToggleAll, Some(keys("F9")), false)
            .expect("changed");
        map.assign(OVERLAY, Some(default), false).expect("taken");
        assert_eq!(
            map.reset(ShortcutAction::ToggleAll),
            Err(ShortcutError::Taken { holder: OVERLAY })
        );
        assert_eq!(map.accelerator(ShortcutAction::ToggleAll), Some(keys("F9")));

        assert_eq!(map.reset(OVERLAY), Ok(vec![StoredChange::Forget(OVERLAY)]));
        assert_eq!(map.holder(default), None);
    }

    #[test]
    fn stored_choices_replace_defaults() {
        let map = ShortcutMap::from_stored([
            (ShortcutAction::ToggleAll, Some(keys("F9"))),
            (ShortcutAction::NewCapture, None),
            (OVERLAY, Some(keys("Alt+1"))),
        ]);
        assert_eq!(map.accelerator(ShortcutAction::ToggleAll), Some(keys("F9")));
        assert_eq!(map.accelerator(ShortcutAction::NewCapture), None);
        assert_eq!(map.accelerator(OVERLAY), Some(keys("Alt+1")));
        assert_eq!(
            map.accelerator(ShortcutAction::ToggleFreeze),
            ShortcutAction::ToggleFreeze.default_accelerator()
        );
        assert_eq!(map.bindings().count(), 6);
    }

    #[test]
    fn a_combination_is_never_given_out_twice_when_loading() {
        // The user gave an overlay what is the default of another action.
        let taken = keys("Ctrl+Alt+Shift+T");
        let map = ShortcutMap::from_stored([(OVERLAY, Some(taken))]);
        assert_eq!(map.holder(taken), Some(OVERLAY));
        assert_eq!(map.accelerator(ShortcutAction::ToggleClickThrough), None);

        // The emergency action wins against anything stored.
        let emergency = keys("Ctrl+Alt+Shift+Backspace");
        let map = ShortcutMap::from_stored([
            (ShortcutAction::ToggleAll, Some(emergency)),
            (OVERLAY, Some(emergency)),
        ]);
        assert_eq!(map.holder(emergency), Some(ShortcutAction::Emergency));
        assert_eq!(map.accelerator(ShortcutAction::ToggleAll), None);
        assert_eq!(map.accelerator(OVERLAY), None);

        // A stored "off" for the emergency action is not honoured.
        let map = ShortcutMap::from_stored([(ShortcutAction::Emergency, None)]);
        assert_eq!(map.accelerator(ShortcutAction::Emergency), Some(emergency));

        let all: Vec<_> = map.accelerators().collect();
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(all.len(), unique.len());
    }

    #[test]
    fn shortcuts_of_closed_overlays_are_dropped() {
        let mut map = ShortcutMap::with_defaults();
        let other = ShortcutAction::ToggleOverlay(OverlayId(4));
        map.assign(OVERLAY, Some(keys("Alt+1")), false)
            .expect("set");
        map.assign(other, Some(keys("Alt+2")), false).expect("set");

        assert_eq!(
            map.retain_overlays(&[OverlayId(4), OverlayId(9)]),
            [OVERLAY]
        );
        assert_eq!(map.accelerator(OVERLAY), None);
        assert_eq!(map.accelerator(other), Some(keys("Alt+2")));
        assert_eq!(map.retain_overlays(&[OverlayId(4)]), []);
        assert_eq!(map.bindings().count(), 6);
    }

    #[test]
    fn shortcut_info_uses_camel_case_keys() {
        let info = ShortcutInfo {
            action: "emergency".into(),
            accelerator: Some("Ctrl+Alt+Shift+Backspace".into()),
            default_accelerator: None,
            status: ShortcutStatus::Unavailable,
        };
        let json = serde_json::to_value(&info).expect("serialize");
        assert_eq!(json["defaultAccelerator"], serde_json::Value::Null);
        assert_eq!(json["status"], "unavailable");
    }
}
