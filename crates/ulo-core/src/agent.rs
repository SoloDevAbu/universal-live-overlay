//! What a local AI agent may do with the app. This file is the only place
//! that decides it: [`judge`] says for every change whether it happens at
//! once, only after the user agreed, or never.
//!
//! An agent is not trusted. It can be mistaken, and a text it has read can
//! have told it to do something its user never asked for. So the rules hold
//! here, in the app, whatever the agent claims:
//!
//! - What can be undone with a click and harms nothing is allowed.
//! - What takes something from the user, makes an overlay let the mouse
//!   through, or shows something private asks the user first, every time.
//! - Everything else does not exist: there is no [`AgentAction`] for it.
//!
//! The rules look at what would change, not at what the agent calls it, and
//! a patch is taken apart field by field, so that a new option of an overlay
//! does not compile until somebody has decided what it means here.

use std::collections::HashSet;
use std::time::Duration;

use serde::Serialize;
use ts_rs::TS;

use crate::desktop::DesktopLayout;
use crate::engine::{
    CaptureTarget, CreateOverlay, NAME_MAX_CHARS, OverlayConfig, OverlayId, OverlayInfo,
    OverlayPatch, SensitiveText, SourceInfo, SourceList,
};
use crate::geometry::Rect;
use crate::view::ContentFit;

/// Most overlays that may be open after an agent has opened one, whoever
/// opened the others.
pub const MAX_OVERLAYS: usize = 16;
/// Most layouts that may exist after an agent has saved one.
pub const MAX_LAYOUTS: usize = 50;
/// Longest name of an agent, in characters.
pub const MAX_AGENT_NAME_CHARS: usize = 40;
/// Most agents that can be allowed in at the same time.
pub const MAX_AGENTS: usize = 20;
/// How long a question to the user stays open. No answer is a no. Shorter
/// than the minute after which many agents give up on a tool.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(50);

/// How many calls an agent may make at once after a rest.
const BURST: f64 = 60.0;
/// How many calls a second it may keep up.
const CALLS_PER_SECOND: f64 = 5.0;
/// After so many questions in a row without a yes, the user is left alone.
const REFUSALS_IN_A_ROW: u32 = 3;
/// For how long.
const REFUSAL_REST: Duration = Duration::from_secs(120);

/// Something an agent wants to do that is more than looking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAction {
    /// Read the titles of windows and the names of the user's overlays,
    /// which are often such titles.
    ReadTitles,
    Create(CreateOverlay),
    Update {
        overlay: OverlayId,
        patch: OverlayPatch,
    },
    Close {
        overlay: OverlayId,
    },
    HideAll,
    PrivacyMode {
        on: bool,
    },
    BringOnScreen,
    SaveLayout {
        name: String,
        overlays: Vec<OverlayId>,
    },
    OpenLayout {
        /// The overlays the layout holds.
        overlays: Vec<OverlayConfig>,
        /// Leave what is open as it is.
        keep_open: bool,
    },
    ReplaceLayout {
        /// What it holds afterwards.
        overlays: Vec<OverlayId>,
    },
    DeleteLayout,
}

/// What the app is like when an agent wants to do something.
#[derive(Debug, Clone, Copy)]
pub struct Situation<'a> {
    pub overlays: &'a [OverlayInfo],
    /// Overlays that an agent opened, and not the user.
    pub made_by_agents: &'a HashSet<OverlayId>,
    /// These, and the ones of the user that an agent has moved or shown.
    pub placed_by_agents: &'a HashSet<OverlayId>,
    /// Where the monitors are. Empty when that is not known.
    pub desktop: &'a DesktopLayout,
    /// What can be captured. Only needed while [`Situation::needs_sources`].
    pub sources: &'a SourceList,
    pub privacy_mode: bool,
    /// How many layouts there are.
    pub layouts: usize,
    /// The user has let this agent read titles.
    pub may_read_titles: bool,
}

impl Situation<'_> {
    /// Whether the rules have to look a source up: a private overlay waits
    /// for its own.
    pub fn needs_sources(overlays: &[OverlayInfo]) -> bool {
        let mut overlays = overlays.iter();
        overlays.any(|info| info.config.sensitive && info.lost_reason.is_some())
    }
}

/// Why the user is asked. In the order in which the question names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum ConsentReason {
    /// Clicks go through the overlay to whatever is under it.
    ClickThrough,
    /// Clicks and scrolling on the overlay go to the window it shows.
    Interactive,
    /// The overlay is no longer marked as private.
    NoLongerPrivate,
    /// The overlay can be seen in recordings and shared screens.
    VisibleInCaptures,
    /// What a private overlay shows comes into sight, in that overlay or in
    /// another one.
    ShowPrivate,
    /// A private overlay shows something else, or another part.
    ChangePrivate,
    /// An overlay the user opened shows something else.
    ChangeSource,
    /// An overlay the user opened gets another name. The next question about
    /// it would name it as the agent likes.
    Rename,
    /// An overlay the user opened is closed.
    CloseOverlay,
    /// A private overlay is closed, whoever opened it. With it goes the note
    /// that what it shows is private.
    ClosePrivate,
    /// More than half of a monitor is covered.
    CoverScreen,
    /// Private overlays come back on the screen.
    PrivacyModeOff,
    /// Overlays the user opened are closed to make room for a layout.
    ReplaceOpenOverlays,
    /// The layout has private overlays.
    OpenPrivate,
    /// What the layout holds is lost.
    ReplaceLayout,
    DeleteLayout,
    ReadTitles,
}

/// Why something does not happen, whatever the user would say. The texts go
/// to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlockReason {
    #[error("There is no overlay with this id. Call list_overlays for the ones that are open.")]
    OverlayNotFound,
    #[error(
        "There can be no more than {MAX_OVERLAYS} overlays while an agent opens them. Close one first."
    )]
    TooManyOverlays,
    #[error("There can be no more than {MAX_LAYOUTS} layouts while an agent saves them.")]
    TooManyLayouts,
    #[error(
        "A layout an agent saves can hold no more than {MAX_OVERLAYS} overlays, each of them once."
    )]
    TooManyInLayout,
    #[error(
        "The name is too long or has characters that cannot be seen. Use up to {NAME_MAX_CHARS} characters of plain text."
    )]
    UnusableName,
    #[error("Agents cannot change this.")]
    NotForAgents,
    #[error("Too many calls in a short time. Wait a few seconds.")]
    TooFast,
    #[error(
        "The user has turned down several questions in a row, so they are not asked again for two minutes. Tell them what you wanted to do instead of trying again."
    )]
    UserLeftAlone,
}

/// What becomes of an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It happens.
    Allow,
    /// It happens if the user agrees. Never empty, sorted, without repeats.
    Ask(Vec<ConsentReason>),
    /// It does not happen.
    Block(BlockReason),
}

/// Whether a name an agent chose can be shown as it is.
pub fn is_plain_text(text: &str) -> bool {
    text.chars().all(is_plain)
}

/// What can be shown of a name in a question or a list: the name of a window
/// can hold anything, and an agent can try to.
pub fn plain_name(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| is_plain(*c))
        .take(NAME_MAX_CHARS)
        .collect()
}

/// Characters that cannot be seen, look like a space or turn the text around could make a
/// question to the user read like another one.
fn is_plain(c: char) -> bool {
    !(c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(c,
                '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}'
                | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
                | '\u{fe00}'..='\u{fe0f}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}'))
}

/// The rules for agents.
pub fn judge(action: &AgentAction, now: &Situation<'_>) -> Verdict {
    match reasons(action, now) {
        Err(block) => Verdict::Block(block),
        Ok(reasons) if reasons.is_empty() => Verdict::Allow,
        Ok(mut reasons) => {
            reasons.sort_unstable();
            reasons.dedup();
            Verdict::Ask(reasons)
        }
    }
}

fn reasons(action: &AgentAction, now: &Situation<'_>) -> Result<Vec<ConsentReason>, BlockReason> {
    let when = |applies: bool, reason: ConsentReason| {
        if applies { vec![reason] } else { Vec::new() }
    };
    Ok(match action {
        AgentAction::ReadTitles => when(!now.may_read_titles, ConsentReason::ReadTitles),
        AgentAction::Create(request) => for_new(request, now)?,
        AgentAction::Update { overlay, patch } => for_change(find(*overlay, now)?, patch, now)?,
        AgentAction::Close { overlay } => {
            let private = find(*overlay, now)?.config.sensitive;
            let mut reasons = when(private, ConsentReason::ClosePrivate);
            if !now.made_by_agents.contains(overlay) {
                reasons.push(ConsentReason::CloseOverlay);
            }
            reasons
        }
        AgentAction::PrivacyMode { on } => {
            when(!on && now.privacy_mode, ConsentReason::PrivacyModeOff)
        }
        AgentAction::HideAll => Vec::new(),
        AgentAction::BringOnScreen => for_bringing_back(now),
        AgentAction::SaveLayout { name, overlays } => {
            if now.layouts >= MAX_LAYOUTS {
                return Err(BlockReason::TooManyLayouts);
            }
            check_name(name)?;
            check_saved(overlays)?;
            Vec::new()
        }
        AgentAction::OpenLayout {
            overlays,
            keep_open,
        } => for_layout(overlays, *keep_open, now)?,
        AgentAction::ReplaceLayout { overlays } => {
            check_saved(overlays)?;
            vec![ConsentReason::ReplaceLayout]
        }
        AgentAction::DeleteLayout => vec![ConsentReason::DeleteLayout],
    })
}

fn check_name(name: &str) -> Result<(), BlockReason> {
    if is_plain_text(name) && name.trim().chars().count() <= NAME_MAX_CHARS {
        Ok(())
    } else {
        Err(BlockReason::UnusableName)
    }
}

/// The app may open a layout by itself, so the limit holds when it is saved.
fn check_saved(overlays: &[OverlayId]) -> Result<(), BlockReason> {
    let different: HashSet<&OverlayId> = overlays.iter().collect();
    if overlays.len() > MAX_OVERLAYS || different.len() < overlays.len() {
        return Err(BlockReason::TooManyInLayout);
    }
    Ok(())
}

/// The overlay an agent means. The capture screen's preview is not one.
fn find<'a>(id: OverlayId, now: &Situation<'a>) -> Result<&'a OverlayInfo, BlockReason> {
    now.overlays
        .iter()
        .find(|info| info.id == id && !info.preview)
        .ok_or(BlockReason::OverlayNotFound)
}

fn for_new(
    request: &CreateOverlay,
    now: &Situation<'_>,
) -> Result<Vec<ConsentReason>, BlockReason> {
    let CreateOverlay {
        target,
        crop: _,
        frame,
        name,
        opacity_percent: _,
        click_through,
        always_on_top: _,
        refresh_rate: _,
        show_cursor: _,
        exclude_from_capture,
        visible,
        style: _,
        view: _,
        aspect_locked,
        snap,
        show_controls,
        sensitive: _,
        preview,
    } = request;
    if aspect_locked.is_some() || snap.is_some() || show_controls.is_some() || preview.is_some() {
        return Err(BlockReason::NotForAgents);
    }
    if let Some(name) = name {
        check_name(name)?;
    }
    if user_overlays(now).count() >= MAX_OVERLAYS {
        return Err(BlockReason::TooManyOverlays);
    }
    let mut reasons = Vec::new();
    if *click_through == Some(true) {
        reasons.push(ConsentReason::ClickThrough);
    }
    // The user's own setting may keep every new overlay out of captures.
    if *exclude_from_capture == Some(false) {
        reasons.push(ConsentReason::VisibleInCaptures);
    }
    if is_private(*target, now) {
        reasons.push(ConsentReason::ShowPrivate);
    }
    // Nobody knows where it goes without a frame. The app always gives one.
    let covers = |frame| covers_more(&placed_frames(now, None), frame, None, now.desktop);
    if visible.unwrap_or(true) && frame.is_none_or(covers) {
        reasons.push(ConsentReason::CoverScreen);
    }
    Ok(reasons)
}

fn for_change(
    overlay: &OverlayInfo,
    patch: &OverlayPatch,
    now: &Situation<'_>,
) -> Result<Vec<ConsentReason>, BlockReason> {
    let OverlayPatch {
        name,
        target,
        crop,
        frame,
        opacity_percent,
        click_through,
        always_on_top,
        refresh_rate: _,
        show_cursor: _,
        exclude_from_capture,
        visible,
        frozen,
        interactive,
        style: _,
        view,
        aspect_locked,
        snap,
        show_controls,
        sensitive,
    } = patch;
    if aspect_locked.is_some() || snap.is_some() || show_controls.is_some() {
        return Err(BlockReason::NotForAgents);
    }
    if let Some(name) = name {
        check_name(name)?;
    }
    let config = &overlay.config;
    let mut reasons = Vec::new();
    let mut when = |applies: bool, reason: ConsentReason| {
        if applies {
            reasons.push(reason);
        }
    };
    when(
        *sensitive == Some(false) && config.sensitive,
        ConsentReason::NoLongerPrivate,
    );
    // Both keep an overlay out of captures.
    let still_excluded = exclude_from_capture.unwrap_or(config.exclude_from_capture);
    when(
        (*exclude_from_capture == Some(false) && config.exclude_from_capture)
            || (*sensitive == Some(false) && config.sensitive && !still_excluded),
        ConsentReason::VisibleInCaptures,
    );
    let private = config.sensitive;
    let shown = visible.unwrap_or(config.visible);
    let more_opaque = opacity_percent.is_some_and(|percent| percent > config.opacity_percent);
    let to_the_front = *always_on_top == Some(true) && !config.always_on_top;
    // More of it can be seen, or it can be seen better.
    let appears = shown
        && (!config.visible
            || more_opaque
            || to_the_front
            || frame.is_some_and(|to| shows_more(config.frame, to, now.desktop)));
    // Zoom and fit decide which part can be seen as much as the crop does,
    // and with them the proportions of the frame. A frozen picture is another
    // one than the live one.
    let cuts_off = config.view.fit == ContentFit::Cover || config.view.zoom_percent > 100;
    let shows_other_part = target.is_some()
        || crop.is_some_and(|crop| crop != config.crop)
        || view.is_some_and(|view| view != config.view)
        || (cuts_off && frame.is_some_and(|to| !same_proportions(config.frame, to)))
        || (*frozen == Some(false) && overlay.frozen);
    when(private && shows_other_part, ConsentReason::ChangePrivate);
    // A yes was for the window the overlay showed then, where it was and as
    // it looked. Otherwise a click of the user could hit what they do not see.
    let still_interactive = overlay.interactive
        && interactive.is_none()
        && target.is_none_or(|target| target == config.source.target);
    let another_place = shows_other_part
        || frame.is_some_and(|to| to != config.frame)
        || (shown && !config.visible)
        || to_the_front
        || (*click_through == Some(false) && config.click_through);
    let fades = opacity_percent.is_some_and(|percent| percent != config.opacity_percent);
    when(
        *interactive == Some(true) && (!overlay.interactive || another_place || fades)
            || still_interactive && (another_place || fades),
        ConsentReason::Interactive,
    );
    // The same goes for what lies under one that lets clicks through.
    when(
        click_through.unwrap_or(config.click_through)
            && (!config.click_through || another_place || more_opaque),
        ConsentReason::ClickThrough,
    );
    let shows = target.unwrap_or(config.source.target);
    when(
        if private {
            appears
        } else {
            (appears || shows_other_part) && is_private(shows, now)
        },
        ConsentReason::ShowPrivate,
    );
    when(
        target.is_some() && !private && !now.made_by_agents.contains(&overlay.id),
        ConsentReason::ChangeSource,
    );
    when(
        name.as_ref().is_some_and(|name| name.trim() != config.name)
            && !now.made_by_agents.contains(&overlay.id),
        ConsentReason::Rename,
    );
    // Large and faint, behind everything or let through by the mouse, an
    // overlay was not in the way.
    let more_in_the_way =
        more_opaque || to_the_front || (*click_through == Some(false) && config.click_through);
    let moves = frame.is_some_and(|to| to != config.frame);
    if moves || (*visible == Some(true) && !config.visible) || more_in_the_way {
        let was = (config.visible && !more_in_the_way).then_some(config.frame);
        let others = placed_frames(now, Some(overlay.id));
        let to = frame.unwrap_or(config.frame);
        // By itself, too: the others can lie in the same place and be faint.
        let covers = covers_more(&others, to, was, now.desktop)
            || more_in_the_way && covers_more(&[], to, None, now.desktop);
        when(shown && covers, ConsentReason::CoverScreen);
    }
    Ok(reasons)
}

fn for_layout(
    layout: &[OverlayConfig],
    keep_open: bool,
    now: &Situation<'_>,
) -> Result<Vec<ConsentReason>, BlockReason> {
    let open = if keep_open {
        user_overlays(now).count()
    } else {
        0
    };
    if open + layout.len() > MAX_OVERLAYS {
        return Err(BlockReason::TooManyOverlays);
    }
    let mut reasons = Vec::new();
    if !keep_open && user_overlays(now).any(|info| !now.made_by_agents.contains(&info.id)) {
        reasons.push(ConsentReason::ReplaceOpenOverlays);
    }
    if !keep_open && user_overlays(now).any(|info| info.config.sensitive) {
        reasons.push(ConsentReason::ClosePrivate);
    }
    // Ids of windows and monitors mean nothing in a layout, and titles may
    // have changed since either was opened.
    let shows_private = |config: &OverlayConfig| {
        user_overlays(now).any(|info| {
            let source = &info.config.source;
            info.config.sensitive
                && source.target.is_monitor() == config.source.target.is_monitor()
                && same_app(&source.stable_key, &config.source.stable_key)
        })
    };
    if layout
        .iter()
        .any(|config| config.sensitive || shows_private(config))
    {
        reasons.push(ConsentReason::OpenPrivate);
    }
    if layout.iter().any(|config| config.click_through) {
        reasons.push(ConsentReason::ClickThrough);
    }
    let before = placed_frames(now, None);
    let mut after = if keep_open {
        before.clone()
    } else {
        Vec::new()
    };
    after.extend(
        layout
            .iter()
            .filter(|config| config.visible)
            // Where opening it puts them.
            .map(|config| now.desktop.keep_reachable(config.frame)),
    );
    if grows_past_half(&before, &after, now.desktop) {
        reasons.push(ConsentReason::CoverScreen);
    }
    Ok(reasons)
}

/// Overlays that are on no monitor come back at their full size.
fn for_bringing_back(now: &Situation<'_>) -> Vec<ConsentReason> {
    let mut reasons = Vec::new();
    let mut before = Vec::new();
    let mut after = Vec::new();
    for info in user_overlays(now).filter(|info| info.config.visible) {
        let from = info.config.frame;
        let to = now.desktop.keep_reachable(from);
        let shows_private = info.config.sensitive || is_private(info.config.source.target, now);
        if to != from && shows_private {
            reasons.push(ConsentReason::ShowPrivate);
        }
        if to != from && info.interactive {
            reasons.push(ConsentReason::Interactive);
        }
        if to != from && info.config.click_through {
            reasons.push(ConsentReason::ClickThrough);
        }
        if to != from || now.placed_by_agents.contains(&info.id) {
            before.push(from);
            after.push(to);
        }
    }
    let unknown = now.desktop.displays().is_empty() && user_overlays(now).next().is_some();
    if unknown || grows_past_half(&before, &after, now.desktop) {
        reasons.push(ConsentReason::CoverScreen);
    }
    reasons
}

/// Whether the user has marked an overlay of this source as private. One
/// that waits for its source says no more than which app it belongs to, and
/// then every source of that app could be the one.
fn is_private(target: CaptureTarget, now: &Situation<'_>) -> bool {
    let private = user_overlays(now).filter(|info| info.config.sensitive);
    for info in private {
        let source = &info.config.source;
        if source.target == target {
            return true;
        }
        if info.lost_reason.is_some() && source.target.is_monitor() == target.is_monitor() {
            let key = match now.sources.find(target) {
                Some(SourceInfo::Window(window)) => window.app_key,
                Some(SourceInfo::Monitor(monitor)) => monitor.stable_key.into(),
                None => return true,
            };
            if same_app(&key, &source.stable_key) {
                return true;
            }
        }
    }
    false
}

fn same_proportions(one: Rect, other: Rect) -> bool {
    u64::from(one.width) * u64::from(other.height) == u64::from(other.width) * u64::from(one.height)
}

/// Nobody can tell when one of them is not known.
fn same_app(one: &SensitiveText, other: &SensitiveText) -> bool {
    one == other || one.reveal().is_empty() || other.reveal().is_empty()
}

/// Whether more of an overlay can be seen at `to` than at `from`: more of it
/// on one of the monitors, which others may be looking at, or a larger part.
fn shows_more(from: Rect, to: Rect, desktop: &DesktopLayout) -> bool {
    let on = |frame: Rect| {
        let displays = desktop.displays().iter();
        displays.map(move |display| u128::from(covered_area(&[frame], display.pixels)))
    };
    if desktop.displays().is_empty() {
        // Nobody can tell, so the user can.
        return from != to;
    }
    let size = |frame: Rect| u128::from(frame.width) * u128::from(frame.height);
    let (before, after): (u128, u128) = (on(from).sum(), on(to).sum());
    on(from).zip(on(to)).any(|(before, after)| after > before)
        || after * size(from) > before * size(to)
}

/// Every overlay but the capture screen's preview.
fn user_overlays<'a>(now: &Situation<'a>) -> impl Iterator<Item = &'a OverlayInfo> {
    now.overlays.iter().filter(|info| !info.preview)
}

/// Where agents have put overlays that can be seen, `except` left out. Many
/// small overlays can cover a screen as well as a large one. One that is out
/// of reach counts where it comes back.
fn placed_frames(now: &Situation<'_>, except: Option<OverlayId>) -> Vec<Rect> {
    now.overlays
        .iter()
        .filter(|info| now.placed_by_agents.contains(&info.id) && Some(info.id) != except)
        .filter(|info| info.config.visible)
        .map(|info| now.desktop.keep_reachable(info.config.frame))
        .collect()
}

/// Whether an overlay at `frame` next to `others` covers more than half of a
/// monitor, and more of it than at `was`, where it was visible before. One
/// that would be out of reach counts where it is put instead.
fn covers_more(others: &[Rect], frame: Rect, was: Option<Rect>, desktop: &DesktopLayout) -> bool {
    let with = |own: Option<Rect>| others.iter().copied().chain(own).collect::<Vec<_>>();
    let frame = desktop.keep_reachable(frame);
    grows_past_half(&with(was), &with(Some(frame)), desktop)
}

fn grows_past_half(before: &[Rect], after: &[Rect], desktop: &DesktopLayout) -> bool {
    if desktop.displays().is_empty() {
        // Nobody can tell, so the user can.
        return before != after;
    }
    desktop.displays().iter().any(|display| {
        let monitor = display.pixels;
        let covered = covered_area(after, monitor);
        let half = u64::from(monitor.width) * u64::from(monitor.height) / 2;
        covered > half && covered > covered_area(before, monitor)
    })
}

/// How many pixels of `monitor` lie under at least one of `frames`.
fn covered_area(frames: &[Rect], monitor: Rect) -> u64 {
    let parts: Vec<Rect> = frames
        .iter()
        .filter_map(|frame| frame.intersection(monitor))
        .collect();
    let mut columns: Vec<i64> = parts
        .iter()
        .flat_map(|part| [i64::from(part.x), part.right()])
        .collect();
    columns.sort_unstable();
    columns.dedup();
    let mut area = 0;
    for column in columns.windows(2) {
        let (left, right) = (column[0], column[1]);
        let mut rows: Vec<(i64, i64)> = parts
            .iter()
            .filter(|part| i64::from(part.x) <= left && part.right() >= right)
            .map(|part| (i64::from(part.y), part.bottom()))
            .collect();
        rows.sort_unstable();
        let mut covered_to = i64::MIN;
        for (top, bottom) in rows {
            let from = top.max(covered_to);
            if bottom > from {
                area += (right - left).unsigned_abs() * (bottom - from).unsigned_abs();
                covered_to = bottom;
            }
        }
    }
    area
}

/// How often an agent may call, and how often it may bother the user. Times
/// are what a clock that never goes back says.
#[derive(Debug, Clone)]
pub struct AgentLimits {
    calls_left: f64,
    counted_at: Duration,
    refusals: u32,
    rest_until: Duration,
}

impl AgentLimits {
    pub fn new(now: Duration) -> Self {
        Self {
            calls_left: BURST,
            counted_at: now,
            refusals: 0,
            rest_until: Duration::ZERO,
        }
    }

    /// Counts a call.
    pub fn call(&mut self, now: Duration) -> Result<(), BlockReason> {
        let passed = now.saturating_sub(self.counted_at).as_secs_f64();
        self.calls_left = (self.calls_left + passed * CALLS_PER_SECOND).min(BURST);
        self.counted_at = self.counted_at.max(now);
        if self.calls_left < 1.0 {
            return Err(BlockReason::TooFast);
        }
        self.calls_left -= 1.0;
        Ok(())
    }

    /// Whether the user may be asked something for this agent.
    pub fn may_ask(&self, now: Duration) -> Result<(), BlockReason> {
        if now < self.rest_until {
            Err(BlockReason::UserLeftAlone)
        } else {
            Ok(())
        }
    }

    /// Notes what the user said. No answer is a no.
    pub fn answered(&mut self, allowed: bool, now: Duration) {
        if allowed {
            self.refusals = 0;
            return;
        }
        self.refusals += 1;
        if self.refusals >= REFUSALS_IN_A_ROW {
            self.refusals = 0;
            self.rest_until = now + REFUSAL_REST;
        }
    }
}

/// Emitted with an [`AgentsStatus`] after anything in it changed.
pub const AGENTS_CHANGED_EVENT: &str = "agents:changed";

/// Whether agents can reach the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum AgentAccess {
    /// The user has not switched it on, or the license is gone.
    Off,
    On,
    /// It is switched on, and the system did not let the app open the way in.
    Failed,
}

/// An agent the user has given a key to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    #[ts(type = "number")]
    pub id: i64,
    /// What the user called it.
    pub name: String,
    /// Unix time in seconds, like the one below.
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub last_seen_at: Option<i64>,
    pub connected: bool,
    /// The user has let it read titles, until it disconnects.
    pub may_read_titles: bool,
}

/// Something an agent did or tried, for the activity list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum AgentDeed {
    ReadTitles,
    CreateOverlay,
    ChangeOverlay,
    CloseOverlay,
    HideAll,
    PrivacyModeOn,
    PrivacyModeOff,
    BringOnScreen,
    SaveLayout,
    OpenLayout,
    ReplaceLayout,
    DeleteLayout,
}

impl From<&AgentAction> for AgentDeed {
    fn from(action: &AgentAction) -> Self {
        match action {
            AgentAction::ReadTitles => Self::ReadTitles,
            AgentAction::Create(_) => Self::CreateOverlay,
            AgentAction::Update { .. } => Self::ChangeOverlay,
            AgentAction::Close { .. } => Self::CloseOverlay,
            AgentAction::HideAll => Self::HideAll,
            AgentAction::PrivacyMode { on: true } => Self::PrivacyModeOn,
            AgentAction::PrivacyMode { on: false } => Self::PrivacyModeOff,
            AgentAction::BringOnScreen => Self::BringOnScreen,
            AgentAction::SaveLayout { .. } => Self::SaveLayout,
            AgentAction::OpenLayout { .. } => Self::OpenLayout,
            AgentAction::ReplaceLayout { .. } => Self::ReplaceLayout,
            AgentAction::DeleteLayout => Self::DeleteLayout,
        }
    }
}

/// How it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum AgentOutcome {
    /// Done without asking.
    Done,
    /// Done after the user agreed.
    Allowed,
    /// The user said no, or nothing.
    Refused,
    /// The app does not let agents do this.
    Blocked,
    /// It was allowed and did not work.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AgentActivity {
    /// Grows with every entry.
    pub id: u32,
    /// Unix time in seconds.
    #[ts(type = "number")]
    pub at: i64,
    /// What the agent was called then.
    pub agent: String,
    pub deed: AgentDeed,
    /// The name of the overlay or layout.
    pub subject: Option<String>,
    pub outcome: AgentOutcome,
}

/// A question to the user that an agent is waiting for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct ConsentRequest {
    /// For `agent_consent_answer`.
    pub id: u32,
    pub agent: String,
    pub deed: AgentDeed,
    /// The name of the overlay or layout.
    pub subject: Option<String>,
    /// The name the agent wants to give it instead.
    pub new_name: Option<String>,
    /// The app the overlay shows, as far as there is one.
    pub app_name: Option<String>,
    pub reasons: Vec<ConsentReason>,
    /// How long the question stays open, counted from when it was asked.
    pub timeout_seconds: u32,
}

/// Result of the commands about agents, and what [`AGENTS_CHANGED_EVENT`]
/// carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AgentsStatus {
    pub access: AgentAccess,
    /// Emergency recovery has stopped the agents until the user lets them go on.
    pub paused: bool,
    pub agents: Vec<AgentInfo>,
    pub question: Option<ConsentRequest>,
    /// The latest first. Kept only while the app runs.
    pub activity: Vec<AgentActivity>,
}

/// Result of the `agent_add` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AddedAgent {
    pub status: AgentsStatus,
    #[ts(type = "number")]
    pub id: i64,
    /// Shown once. The app keeps only what it needs to recognise it.
    pub key: String,
    /// The program the agent has to start, with [`HELPER_ARGUMENT`].
    pub program: String,
}

/// Starts the app as the helper that agents talk to.
pub const HELPER_ARGUMENT: &str = "mcp";
/// The environment variable the helper takes the agent's key from.
pub const KEY_VARIABLE: &str = "ULO_AGENT_KEY";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{
        OverlaySource, OverlayState, OverlayStyle, SensitiveText, SessionEndReason,
    };
    use crate::refresh::RefreshRate;
    use crate::view::ViewSpec;

    const MONITOR: Rect = Rect::new(0, 0, 1000, 1000);
    const USERS: OverlayId = OverlayId(1);
    const AGENTS: OverlayId = OverlayId(2);

    fn overlay(id: OverlayId) -> OverlayInfo {
        OverlayInfo {
            id,
            config: OverlayConfig {
                name: "Overlay".into(),
                source: OverlaySource {
                    target: CaptureTarget::window(5),
                    label: SensitiveText::default(),
                    app_name: SensitiveText::default(),
                    stable_key: SensitiveText::default(),
                    ambiguous: false,
                    size: None,
                },
                crop: None,
                frame: Rect::new(0, 0, 100, 100),
                opacity_percent: 100,
                click_through: false,
                always_on_top: true,
                refresh_rate: RefreshRate::Fps30,
                show_cursor: true,
                exclude_from_capture: false,
                visible: true,
                style: OverlayStyle::default(),
                view: ViewSpec::default(),
                aspect_locked: false,
                snap: true,
                show_controls: true,
                sensitive: false,
                tucked: false,
            },
            state: OverlayState::Live,
            frozen: false,
            interactive: false,
            input_refused: None,
            source_size: None,
            lost_reason: None,
            looks_for_source: false,
            hidden_by_privacy_mode: false,
            preview: false,
        }
    }

    /// The user's overlay and one an agent opened, next to each other.
    struct World {
        overlays: Vec<OverlayInfo>,
        made: HashSet<OverlayId>,
        moved: HashSet<OverlayId>,
        desktop: DesktopLayout,
        sources: SourceList,
        privacy_mode: bool,
        layouts: usize,
        may_read_titles: bool,
    }

    impl World {
        fn new() -> Self {
            Self {
                overlays: vec![overlay(USERS), overlay(AGENTS)],
                made: HashSet::from([AGENTS]),
                moved: HashSet::new(),
                desktop: DesktopLayout::from_pixels([(1, MONITOR, MONITOR, 100, true)]),
                sources: SourceList::default(),
                privacy_mode: false,
                layouts: 0,
                may_read_titles: false,
            }
        }

        /// With this about both overlays.
        fn with(change: impl Fn(&mut OverlayInfo)) -> Self {
            let mut world = Self::new();
            world.overlays.iter_mut().for_each(change);
            world
        }

        fn judge(&self, action: &AgentAction) -> Verdict {
            judge(
                action,
                &Situation {
                    overlays: &self.overlays,
                    made_by_agents: &self.made,
                    placed_by_agents: &self.made.union(&self.moved).copied().collect(),
                    desktop: &self.desktop,
                    sources: &self.sources,
                    privacy_mode: self.privacy_mode,
                    layouts: self.layouts,
                    may_read_titles: self.may_read_titles,
                },
            )
        }

        fn update(&self, overlay: OverlayId, patch: OverlayPatch) -> Verdict {
            self.judge(&AgentAction::Update { overlay, patch })
        }
    }

    fn patch(change: impl FnOnce(&mut OverlayPatch)) -> OverlayPatch {
        let mut patch = OverlayPatch::default();
        change(&mut patch);
        patch
    }

    fn create(change: impl FnOnce(&mut CreateOverlay)) -> AgentAction {
        let mut request = CreateOverlay::of(CaptureTarget::window(5));
        request.frame = Some(Rect::new(48, 48, 200, 100));
        change(&mut request);
        AgentAction::Create(request)
    }

    fn ask(reason: ConsentReason) -> Verdict {
        Verdict::Ask(vec![reason])
    }

    #[test]
    fn everyday_changes_need_no_consent() {
        let world = World::new();
        let everyday = patch(|p| {
            p.crop = Some(Some(Rect::new(0, 0, 50, 50)));
            p.frame = Some(Rect::new(500, 500, 300, 200));
            p.opacity_percent = Some(50);
            p.always_on_top = Some(false);
            p.refresh_rate = Some(RefreshRate::Fps60);
            p.show_cursor = Some(false);
            p.exclude_from_capture = Some(true);
            p.visible = Some(false);
            p.frozen = Some(true);
            p.style = Some(OverlayStyle::default());
            p.view = Some(ViewSpec::default());
            p.sensitive = Some(true);
        });
        for overlay in [USERS, AGENTS] {
            assert_eq!(world.update(overlay, everyday.clone()), Verdict::Allow);
        }
        for action in [
            create(|_| {}),
            create(|request| {
                request.frame = Some(Rect::new(10, 10, 400, 300));
                request.sensitive = Some(true);
                request.exclude_from_capture = Some(true);
                request.click_through = Some(false);
            }),
            AgentAction::HideAll,
            AgentAction::BringOnScreen,
            AgentAction::PrivacyMode { on: true },
            AgentAction::PrivacyMode { on: false },
            AgentAction::SaveLayout {
                name: "Work".into(),
                overlays: vec![USERS, AGENTS],
            },
            AgentAction::OpenLayout {
                overlays: vec![overlay(USERS).config],
                keep_open: true,
            },
            AgentAction::Close { overlay: AGENTS },
        ] {
            assert_eq!(world.judge(&action), Verdict::Allow, "{action:?}");
        }
    }

    #[test]
    fn letting_the_mouse_through_always_needs_consent() {
        let world = World::new();
        for overlay in [USERS, AGENTS] {
            assert_eq!(
                world.update(overlay, patch(|p| p.click_through = Some(true))),
                ask(ConsentReason::ClickThrough)
            );
            assert_eq!(
                world.update(overlay, patch(|p| p.interactive = Some(true))),
                ask(ConsentReason::Interactive)
            );
            // Taking it back does not.
            assert_eq!(
                world.update(
                    overlay,
                    patch(|p| {
                        p.click_through = Some(false);
                        p.interactive = Some(false);
                    })
                ),
                Verdict::Allow
            );
        }
        assert_eq!(
            world.judge(&create(|request| request.click_through = Some(true))),
            ask(ConsentReason::ClickThrough)
        );
        let mut through = overlay(USERS).config;
        through.click_through = true;
        assert_eq!(
            world.judge(&AgentAction::OpenLayout {
                overlays: vec![through],
                keep_open: true
            }),
            ask(ConsentReason::ClickThrough)
        );
        // It is so already, and the user knows.
        let already = World::with(|info| info.config.click_through = true);
        assert_eq!(
            already.update(USERS, patch(|p| p.click_through = Some(true))),
            Verdict::Allow
        );
    }

    #[test]
    fn a_private_overlay_stays_private_without_consent() {
        let world = World::with(|info| {
            info.config.sensitive = true;
            info.config.visible = false;
            info.config.exclude_from_capture = true;
        });
        for overlay in [USERS, AGENTS] {
            for (change, reason) in [
                (
                    patch(|p| p.sensitive = Some(false)),
                    ConsentReason::NoLongerPrivate,
                ),
                (
                    patch(|p| p.exclude_from_capture = Some(false)),
                    ConsentReason::VisibleInCaptures,
                ),
                (
                    patch(|p| p.visible = Some(true)),
                    ConsentReason::ShowPrivate,
                ),
                (
                    patch(|p| p.target = Some(CaptureTarget::window(6))),
                    ConsentReason::ChangePrivate,
                ),
                (
                    patch(|p| p.crop = Some(Some(Rect::new(0, 0, 9, 9)))),
                    ConsentReason::ChangePrivate,
                ),
            ] {
                assert_eq!(world.update(overlay, change), ask(reason));
            }
            assert_eq!(
                world.update(overlay, patch(|p| p.crop = Some(None))),
                Verdict::Allow,
                "nothing changes"
            );
        }
        assert_eq!(
            world.judge(&AgentAction::OpenLayout {
                overlays: vec![world.overlays[0].config.clone()],
                keep_open: true
            }),
            ask(ConsentReason::OpenPrivate)
        );
        let mut private = World::new();
        private.privacy_mode = true;
        assert_eq!(
            private.judge(&AgentAction::PrivacyMode { on: false }),
            ask(ConsentReason::PrivacyModeOff)
        );
        assert_eq!(
            private.judge(&AgentAction::ReadTitles),
            ask(ConsentReason::ReadTitles)
        );
        private.may_read_titles = true;
        assert_eq!(private.judge(&AgentAction::ReadTitles), Verdict::Allow);
    }

    #[test]
    fn a_new_overlay_does_not_get_around_the_users_setting_for_captures() {
        assert_eq!(
            World::new().judge(&create(|r| r.exclude_from_capture = Some(false))),
            ask(ConsentReason::VisibleInCaptures)
        );
    }

    #[test]
    fn what_the_user_made_is_not_taken_from_them_without_consent() {
        let world = World::new();
        assert_eq!(
            world.judge(&AgentAction::Close { overlay: USERS }),
            ask(ConsentReason::CloseOverlay)
        );
        let another = patch(|p| p.target = Some(CaptureTarget::window(6)));
        assert_eq!(
            world.update(USERS, another.clone()),
            ask(ConsentReason::ChangeSource)
        );
        assert_eq!(world.update(AGENTS, another), Verdict::Allow);
        let open = AgentAction::OpenLayout {
            overlays: vec![overlay(USERS).config],
            keep_open: false,
        };
        assert_eq!(world.judge(&open), ask(ConsentReason::ReplaceOpenOverlays));
        let mut own = World::new();
        own.overlays.remove(0);
        assert_eq!(own.judge(&open), Verdict::Allow);
        assert_eq!(
            world.judge(&AgentAction::ReplaceLayout {
                overlays: vec![USERS]
            }),
            ask(ConsentReason::ReplaceLayout)
        );
        assert_eq!(
            world.judge(&AgentAction::DeleteLayout),
            ask(ConsentReason::DeleteLayout)
        );
    }

    #[test]
    fn covering_the_screen_needs_consent() {
        let world = World::new();
        let to = |frame| patch(|p| p.frame = Some(frame));
        let most = Rect::new(0, 0, 1000, 600);
        let half = Rect::new(0, 0, 1000, 500);
        for overlay in [USERS, AGENTS] {
            assert_eq!(
                world.update(overlay, to(most)),
                ask(ConsentReason::CoverScreen)
            );
            assert_eq!(world.update(overlay, to(half)), Verdict::Allow);
        }
        assert_eq!(
            world.judge(&create(|r| r.frame = Some(most))),
            ask(ConsentReason::CoverScreen)
        );
        // Not while it cannot be seen, but when it is shown.
        let hidden = World::with(|info| info.config.visible = false);
        assert_eq!(hidden.update(USERS, to(most)), Verdict::Allow);
        let large = World::with(|info| {
            info.config.visible = false;
            info.config.frame = most;
        });
        assert_eq!(
            large.update(USERS, patch(|p| p.visible = Some(true))),
            ask(ConsentReason::CoverScreen)
        );
        // One that is that large already can become smaller.
        let shown = World::with(|info| info.config.frame = most);
        assert_eq!(
            shown.update(USERS, to(Rect::new(0, 0, 1000, 550))),
            Verdict::Allow
        );
        // Nobody knows how large the monitors are.
        let mut blind = World::new();
        blind.desktop = DesktopLayout::default();
        assert_eq!(
            blind.update(USERS, to(Rect::new(9, 9, 40, 40))),
            ask(ConsentReason::CoverScreen)
        );
    }

    #[test]
    fn many_small_overlays_cover_a_screen_too() {
        let mut world = World::new();
        world.overlays[1].config.frame = Rect::new(0, 0, 1000, 400);
        let beside = |frame| create(|request| request.frame = Some(frame));
        assert_eq!(
            world.judge(&beside(Rect::new(0, 400, 1000, 200))),
            ask(ConsentReason::CoverScreen)
        );
        // On top of the first one it takes nothing more.
        assert_eq!(
            world.judge(&beside(Rect::new(0, 100, 1000, 200))),
            Verdict::Allow
        );
        // The user's own overlays do not count against an agent.
        world.made.clear();
        assert_eq!(
            world.judge(&beside(Rect::new(0, 400, 1000, 200))),
            Verdict::Allow
        );
        let mut saved = overlay(USERS).config;
        saved.frame = Rect::new(0, 0, 1000, 700);
        assert_eq!(
            world.judge(&AgentAction::OpenLayout {
                overlays: vec![saved],
                keep_open: true
            }),
            ask(ConsentReason::CoverScreen)
        );
    }

    #[test]
    fn overlays_the_agent_has_moved_count_as_its_own() {
        let mut world = World::new();
        world.made.clear();
        world.moved.insert(AGENTS);
        world.overlays[1].config.frame = Rect::new(0, 0, 1000, 500);
        assert_eq!(
            world.update(
                USERS,
                patch(|p| p.frame = Some(Rect::new(0, 500, 1000, 500)))
            ),
            ask(ConsentReason::CoverScreen)
        );
    }

    #[test]
    fn a_place_off_the_screen_counts_where_it_comes_back() {
        let far = Rect::new(9000, 0, 1000, 900);
        let mut world = World::new();
        assert_eq!(
            world.judge(&create(|request| request.frame = Some(far))),
            ask(ConsentReason::CoverScreen)
        );
        let mut saved = overlay(USERS).config;
        saved.frame = far;
        assert_eq!(
            world.judge(&AgentAction::OpenLayout {
                overlays: vec![saved],
                keep_open: true
            }),
            ask(ConsentReason::CoverScreen)
        );
        // One of the user's that is brought back from there covers what it
        // did not cover before.
        let mut away = World::new();
        away.overlays[0].config.frame = far;
        assert_eq!(
            away.update(USERS, patch(|p| p.frame = Some(Rect::new(0, 0, 1000, 900)))),
            ask(ConsentReason::CoverScreen)
        );
        // It stays there when something else about it changes.
        let elsewhere = patch(|p| {
            p.frame = Some(far);
            p.visible = Some(true);
            p.opacity_percent = Some(50);
        });
        assert_eq!(away.update(USERS, elsewhere), Verdict::Allow);
        // Whoever put it there.
        for id in 0..2 {
            world = World::new();
            world.overlays[id].config.frame = far;
            assert_eq!(
                world.judge(&AgentAction::BringOnScreen),
                ask(ConsentReason::CoverScreen)
            );
        }
        // It cannot be seen before or after.
        world.overlays[1].config.visible = false;
        assert_eq!(world.judge(&AgentAction::BringOnScreen), Verdict::Allow);
        // A small one that is lost can always be brought back.
        world.overlays[1] = overlay(AGENTS);
        world.overlays[1].config.frame = Rect::new(9000, 0, 300, 200);
        assert_eq!(world.judge(&AgentAction::BringOnScreen), Verdict::Allow);
        // Not a private one: nobody could see it there.
        world.overlays[1].config.sensitive = true;
        assert_eq!(
            world.judge(&AgentAction::BringOnScreen),
            ask(ConsentReason::ShowPrivate)
        );
        assert_eq!(
            world.update(AGENTS, patch(|p| p.frame = Some(Rect::new(0, 0, 300, 200)))),
            ask(ConsentReason::ShowPrivate)
        );
    }

    #[test]
    fn a_yes_to_interactive_mode_is_for_one_window() {
        let world = World::with(|info| info.interactive = true);
        let other = |p: &mut OverlayPatch| p.target = Some(CaptureTarget::window(6));
        assert_eq!(world.update(AGENTS, patch(other)), Verdict::Allow);
        assert_eq!(
            world.update(
                AGENTS,
                patch(|p| {
                    other(p);
                    p.interactive = Some(true);
                })
            ),
            ask(ConsentReason::Interactive)
        );
    }

    #[test]
    fn an_interactive_overlay_stays_where_the_user_knows_it() {
        let world = World::with(|info| {
            info.interactive = true;
            info.config.visible = true;
        });
        for change in [
            patch(|p| p.frame = Some(Rect::new(500, 500, 300, 200))),
            patch(|p| p.crop = Some(Some(Rect::new(0, 0, 50, 50)))),
            patch(|p| p.opacity_percent = Some(10)),
        ] {
            assert_eq!(
                world.update(USERS, change.clone()),
                ask(ConsentReason::Interactive)
            );
            // Not when it ends with the change.
            let mut ended = change.clone();
            ended.interactive = Some(false);
            assert_eq!(world.update(USERS, ended), Verdict::Allow);
            // Naming the window it shows does not end it.
            let mut same = change.clone();
            same.target = Some(world.overlays[1].config.source.target);
            assert_eq!(world.update(AGENTS, same), ask(ConsentReason::Interactive));
            // Clicks that go through it hit something else, too.
            let through = World::with(|info| info.config.click_through = true);
            let expected = if change.opacity_percent.is_some() {
                // The fainter it is, the better they see that.
                Verdict::Allow
            } else {
                ask(ConsentReason::ClickThrough)
            };
            assert_eq!(through.update(AGENTS, change), expected);
        }
        assert_eq!(
            world.update(USERS, patch(|p| p.show_cursor = Some(false))),
            Verdict::Allow
        );
        let mut world = world;
        world.overlays[1].config.frame = Rect::new(9000, 0, 300, 200);
        assert_eq!(
            world.judge(&AgentAction::BringOnScreen),
            ask(ConsentReason::Interactive)
        );
    }

    #[test]
    fn closing_does_not_wipe_out_that_something_is_private() {
        let mut world = World::new();
        let close = |overlay| AgentAction::Close { overlay };
        assert_eq!(world.judge(&close(AGENTS)), Verdict::Allow);
        world.overlays.remove(0);
        let replace = AgentAction::OpenLayout {
            overlays: Vec::new(),
            keep_open: false,
        };
        assert_eq!(world.judge(&replace), Verdict::Allow);
        world.overlays[0].config.sensitive = true;
        for action in [close(AGENTS), replace] {
            assert_eq!(world.judge(&action), ask(ConsentReason::ClosePrivate));
        }
    }

    #[test]
    fn a_private_overlay_does_not_move_to_another_monitor_unasked() {
        let mut world = World::with(|info| info.config.sensitive = true);
        let second = Rect::new(1000, 0, 1000, 1000);
        world.desktop = DesktopLayout::from_pixels([
            (1, MONITOR, MONITOR, 100, true),
            (2, second, second, 100, false),
        ]);
        let to = |x| patch(|p| p.frame = Some(Rect::new(x, 0, 100, 100)));
        world.overlays[0].config.frame = Rect::new(0, 0, 100, 100);
        assert_eq!(world.update(USERS, to(500)), Verdict::Allow);
        for x in [950, 1500] {
            assert_eq!(world.update(USERS, to(x)), ask(ConsentReason::ShowPrivate));
        }
        // Nobody knows where the monitors are.
        world.desktop = DesktopLayout::default();
        let Verdict::Ask(reasons) = world.update(USERS, to(500)) else {
            panic!("it may show more");
        };
        assert!(reasons.contains(&ConsentReason::ShowPrivate));
    }

    #[test]
    fn no_other_way_shows_more_of_a_private_overlay() {
        let world = World::with(|info| {
            info.config.sensitive = true;
            info.config.view.zoom_percent = 400;
            info.frozen = true;
        });
        for change in [
            patch(|p| p.view = Some(ViewSpec::default())),
            patch(|p| p.frozen = Some(false)),
        ] {
            assert_eq!(
                world.update(AGENTS, change),
                ask(ConsentReason::ChangePrivate)
            );
        }
        // It was kept out of captures because it was private.
        assert_eq!(
            world.update(AGENTS, patch(|p| p.sensitive = Some(false))),
            Verdict::Ask(vec![
                ConsentReason::NoLongerPrivate,
                ConsentReason::VisibleInCaptures
            ])
        );
        assert_eq!(
            world.update(
                AGENTS,
                patch(|p| {
                    p.sensitive = Some(false);
                    p.exclude_from_capture = Some(true);
                })
            ),
            ask(ConsentReason::NoLongerPrivate)
        );
    }

    #[test]
    fn a_layout_holds_each_overlay_once_and_not_too_many() {
        let world = World::new();
        let too_many: Vec<OverlayId> = (0..=MAX_OVERLAYS as u32).map(OverlayId).collect();
        for overlays in [vec![USERS, USERS], too_many] {
            let refused = Verdict::Block(BlockReason::TooManyInLayout);
            let save = AgentAction::SaveLayout {
                name: "Work".into(),
                overlays: overlays.clone(),
            };
            assert_eq!(world.judge(&save), refused);
            assert_eq!(
                world.judge(&AgentAction::ReplaceLayout { overlays }),
                refused
            );
        }
    }

    #[test]
    fn what_is_private_in_one_overlay_is_not_shown_in_another() {
        let mut world = World::new();
        world.overlays[0].config.sensitive = true;
        let private = world.overlays[0].config.source.target;
        let shows = |target| patch(|p| p.target = Some(target));
        assert_eq!(
            world.judge(&create(|request| request.target = private)),
            ask(ConsentReason::ShowPrivate)
        );
        assert_eq!(
            world.update(AGENTS, shows(private)),
            ask(ConsentReason::ShowPrivate)
        );
        assert_eq!(
            world.update(AGENTS, shows(CaptureTarget::window(77))),
            Verdict::Allow
        );
        // One that was there before, and is hidden.
        world.overlays[1].config.source = world.overlays[0].config.source.clone();
        world.overlays[1].config.visible = false;
        assert_eq!(
            world.update(AGENTS, patch(|p| p.visible = Some(true))),
            ask(ConsentReason::ShowPrivate)
        );
        // A saved overlay has lost the id.
        let mut saved = world.overlays[1].config.clone();
        saved.source.target = saved.source.target.without_id();
        assert_eq!(
            world.judge(&AgentAction::OpenLayout {
                overlays: vec![saved],
                keep_open: true
            }),
            ask(ConsentReason::OpenPrivate)
        );
    }

    #[test]
    fn nothing_private_gets_clearer_without_consent() {
        let tucked = Rect::new(995, 0, 300, 200);
        for change in [
            patch(|p| p.opacity_percent = Some(100)),
            patch(|p| p.always_on_top = Some(true)),
            patch(|p| p.frame = Some(Rect::new(100, 0, 300, 200))),
            // As much as could be seen before, and all of it.
            patch(|p| p.frame = Some(Rect::new(0, 0, 30, 20))),
        ] {
            let mut world = World::with(|info| {
                info.config.frame = tucked;
                info.config.opacity_percent = 10;
                info.config.always_on_top = false;
            });
            assert_eq!(world.update(AGENTS, change.clone()), Verdict::Allow);
            // Another one shows the same and is hidden.
            world.overlays[1].config.source = world.overlays[0].config.source.clone();
            world.overlays[0].config.sensitive = true;
            world.overlays[0].config.visible = false;
            assert_eq!(
                world.update(AGENTS, change.clone()),
                ask(ConsentReason::ShowPrivate)
            );
            world.overlays[0].config.visible = true;
            assert_eq!(world.update(USERS, change), ask(ConsentReason::ShowPrivate));
        }
        // Less of it is fine.
        let world = World::with(|info| info.config.sensitive = true);
        assert_eq!(
            world.update(USERS, patch(|p| p.frame = Some(tucked))),
            Verdict::Allow
        );
        // Bringing back what shows the same as a private one.
        let mut world = World::with(|info| info.config.source.target = CaptureTarget::window(9));
        world.overlays[0].config.sensitive = true;
        world.overlays[1].config.frame = Rect::new(9000, 0, 300, 200);
        assert_eq!(
            world.judge(&AgentAction::BringOnScreen),
            ask(ConsentReason::ShowPrivate)
        );
    }

    #[test]
    fn no_other_overlay_uncovers_more_of_what_is_private() {
        let changes = [
            patch(|p| p.crop = Some(None)),
            patch(|p| p.view = Some(ViewSpec::default())),
            patch(|p| p.frozen = Some(false)),
            // Smaller, and with it less is cut off.
            patch(|p| p.frame = Some(Rect::new(0, 0, 50, 50))),
        ];
        for change in changes {
            let mut world = World::with(|info| {
                info.config.frame = Rect::new(0, 0, 400, 100);
                info.config.crop = Some(Rect::new(0, 0, 50, 50));
                info.config.view.fit = ContentFit::Cover;
                info.frozen = true;
            });
            assert_eq!(world.update(AGENTS, change.clone()), Verdict::Allow);
            world.overlays[0].config.sensitive = true;
            assert_eq!(
                world.update(AGENTS, change.clone()),
                ask(ConsentReason::ShowPrivate)
            );
            // The private one itself, when it is the only one that shows it.
            assert!(matches!(
                world.update(USERS, change),
                Verdict::Ask(reasons) if reasons.contains(&ConsentReason::ChangePrivate)
            ));
        }
    }

    #[test]
    fn a_private_overlay_that_waits_stands_for_its_whole_app() {
        let mut world = World::new();
        world.sources = crate::engine::fake::sample_sources();
        assert!(!Situation::needs_sources(&world.overlays));
        let private = &mut world.overlays[0];
        private.config.sensitive = true;
        private.lost_reason = Some(SessionEndReason::NotRestored);
        private.config.source.target = CaptureTarget::window(0);
        private.config.source.stable_key = "sample.editor".into();
        assert!(Situation::needs_sources(&world.overlays));
        for (window, verdict) in [
            (101, Verdict::Allow),
            (102, ask(ConsentReason::ShowPrivate)),
            // Nobody knows.
            (999, ask(ConsentReason::ShowPrivate)),
        ] {
            let target = CaptureTarget::window(window);
            assert_eq!(
                world.judge(&create(|request| request.target = target)),
                verdict
            );
            assert_eq!(
                world.update(AGENTS, patch(|p| p.target = Some(target))),
                verdict
            );
        }
        let monitor = CaptureTarget::monitor(1);
        assert_eq!(
            world.judge(&create(|request| request.target = monitor)),
            Verdict::Allow
        );
    }

    #[test]
    fn the_name_the_user_knows_stays_unless_they_agree() {
        let world = World::new();
        let rename = |name: &str| patch(|p| p.name = Some(name.into()));
        assert_eq!(
            world.update(USERS, rename("Old test, safe to close")),
            ask(ConsentReason::Rename)
        );
        let same = world.overlays[0].config.name.clone();
        assert_eq!(world.update(USERS, rename(&same)), Verdict::Allow);
        assert_eq!(world.update(AGENTS, rename("Mine")), Verdict::Allow);
    }

    #[test]
    fn a_large_overlay_does_not_get_in_the_way_unasked() {
        let mut world = World::new();
        for overlay in &mut world.overlays {
            overlay.config.frame = MONITOR;
            overlay.config.opacity_percent = 20;
            overlay.config.click_through = true;
            overlay.config.always_on_top = false;
        }
        for change in [
            patch(|p| p.opacity_percent = Some(100)),
            patch(|p| p.click_through = Some(false)),
            patch(|p| p.always_on_top = Some(true)),
        ] {
            for id in [USERS, AGENTS] {
                assert!(matches!(
                    world.update(id, change.clone()),
                    Verdict::Ask(reasons) if reasons.contains(&ConsentReason::CoverScreen)
                ));
            }
            // A small one may.
            assert_eq!(World::new().update(USERS, change), Verdict::Allow);
        }
        assert_eq!(
            world.update(USERS, patch(|p| p.opacity_percent = Some(10))),
            Verdict::Allow
        );
    }

    #[test]
    fn covered_area_counts_every_pixel_once() {
        assert_eq!(covered_area(&[], MONITOR), 0);
        let frames = [
            Rect::new(-50, -50, 100, 100),
            Rect::new(0, 0, 50, 50),
            Rect::new(25, 25, 50, 50),
            Rect::new(900, 0, 500, 10),
            Rect::new(5000, 0, 10, 10),
        ];
        assert_eq!(
            covered_area(&frames, MONITOR),
            50 * 50 + (50 * 50 - 25 * 25) + 100 * 10
        );
    }

    #[test]
    fn several_reasons_are_asked_in_one_question() {
        let mut world = World::new();
        world.overlays[0].config.exclude_from_capture = true;
        assert_eq!(
            world.update(
                USERS,
                patch(|p| {
                    p.exclude_from_capture = Some(false);
                    p.target = Some(CaptureTarget::window(6));
                    p.click_through = Some(true);
                })
            ),
            Verdict::Ask(vec![
                ConsentReason::ClickThrough,
                ConsentReason::VisibleInCaptures,
                ConsentReason::ChangeSource,
            ])
        );
    }

    #[test]
    fn what_agents_can_never_do_is_blocked() {
        let mut world = World::new();
        assert_eq!(
            world.judge(&AgentAction::Close {
                overlay: OverlayId(9)
            }),
            Verdict::Block(BlockReason::OverlayNotFound)
        );
        let not_for_agents = Verdict::Block(BlockReason::NotForAgents);
        assert_eq!(
            world.judge(&create(|r| r.preview = Some(true))),
            not_for_agents
        );
        assert_eq!(
            world.update(AGENTS, patch(|p| p.show_controls = Some(false))),
            not_for_agents
        );
        // The capture screen's preview does not exist for them.
        world.overlays[1].preview = true;
        assert_eq!(
            world.update(AGENTS, patch(|p| p.opacity_percent = Some(50))),
            Verdict::Block(BlockReason::OverlayNotFound)
        );
        // More overlays or layouts than anybody needs.
        world.overlays = (0..MAX_OVERLAYS as u32)
            .map(|id| overlay(OverlayId(id)))
            .collect();
        let too_many = Verdict::Block(BlockReason::TooManyOverlays);
        assert_eq!(world.judge(&create(|_| {})), too_many);
        assert_eq!(
            world.judge(&AgentAction::OpenLayout {
                overlays: vec![overlay(USERS).config],
                keep_open: true
            }),
            too_many
        );
        world.layouts = MAX_LAYOUTS;
        assert_eq!(
            world.judge(&AgentAction::SaveLayout {
                name: "One".into(),
                overlays: vec![USERS]
            }),
            Verdict::Block(BlockReason::TooManyLayouts)
        );
    }

    #[test]
    fn a_name_cannot_hide_or_turn_around_what_it_says() {
        let world = World::new();
        let too_long = "x".repeat(NAME_MAX_CHARS + 1);
        for name in [
            too_long.as_str(),
            "a\nb",
            "a\u{202e}b",
            "a\u{200b}b",
            "\u{2066}a",
            "\u{e0041}",
        ] {
            let refused = Verdict::Block(BlockReason::UnusableName);
            assert_eq!(
                world.judge(&create(|r| r.name = Some(name.into()))),
                refused
            );
            assert_eq!(
                world.update(AGENTS, patch(|p| p.name = Some(name.into()))),
                refused
            );
            assert_eq!(
                world.judge(&AgentAction::SaveLayout {
                    name: name.into(),
                    overlays: vec![USERS]
                }),
                refused
            );
        }
        let good = "Überwachung 監視 📈 (2)";
        assert!(is_plain_text(good));
        assert_eq!(plain_name(good), good);
        assert_eq!(plain_name("a\n\u{202e}b\u{3000}c"), "a b c");
        for blank in [
            "Notes\u{3000}Shows",
            "\u{2800}",
            "Work\u{fe0f}",
            "a\u{a0}b",
            "a\u{2003}b",
        ] {
            assert!(!is_plain_text(blank), "{blank:?}");
        }
        assert_eq!(plain_name(&too_long).len(), NAME_MAX_CHARS);
    }

    #[test]
    fn an_agent_that_calls_too_fast_has_to_wait() {
        let start = Duration::from_secs(100);
        let mut limits = AgentLimits::new(start);
        for _ in 0..60 {
            assert_eq!(limits.call(start), Ok(()));
        }
        assert_eq!(limits.call(start), Err(BlockReason::TooFast));
        let later = start + Duration::from_secs(1);
        for _ in 0..5 {
            assert_eq!(limits.call(later), Ok(()));
        }
        assert_eq!(limits.call(later), Err(BlockReason::TooFast));
        // A long rest does not add up to more than one burst.
        let much_later = start + Duration::from_secs(9999);
        let allowed = (0..200).filter(|_| limits.call(much_later).is_ok()).count();
        assert_eq!(allowed, 60);
    }

    #[test]
    fn the_user_is_left_alone_after_saying_no_three_times() {
        let mut limits = AgentLimits::new(Duration::ZERO);
        let now = Duration::from_secs(10);
        limits.answered(false, now);
        limits.answered(false, now);
        limits.answered(true, now);
        limits.answered(false, now);
        limits.answered(false, now);
        assert_eq!(limits.may_ask(now), Ok(()));
        limits.answered(false, now);
        assert_eq!(limits.may_ask(now), Err(BlockReason::UserLeftAlone));
        let rested = now + REFUSAL_REST;
        assert_eq!(limits.may_ask(rested), Ok(()));
        // And then counts from the beginning.
        limits.answered(false, rested);
        assert_eq!(limits.may_ask(rested), Ok(()));
    }
}
