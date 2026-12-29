import type { AgentActivity } from "@/ipc/bindings/AgentActivity";
import type { AgentOutcome } from "@/ipc/bindings/AgentOutcome";
import type { ConsentReason } from "@/ipc/bindings/ConsentReason";
import type { ConsentRequest } from "@/ipc/bindings/ConsentRequest";

type Deed = AgentActivity["deed"];

/** "Claude Code wants to …" */
const WISH: Record<Deed, string> = {
  readTitles: "read window titles",
  createOverlay: "create an overlay",
  changeOverlay: "change an overlay",
  closeOverlay: "close an overlay",
  hideAll: "hide all overlays",
  privacyModeOn: "turn on privacy mode",
  privacyModeOff: "turn off privacy mode",
  bringOnScreen: "bring overlays back on screen",
  saveLayout: "save a layout",
  openLayout: "open a layout",
  replaceLayout: "replace a layout",
  deleteLayout: "delete a layout",
};

/** What happened, in the list of what agents did. */
const DEED: Record<Deed, string> = {
  readTitles: "Read window titles",
  createOverlay: "Create overlay",
  changeOverlay: "Change overlay",
  closeOverlay: "Close overlay",
  hideAll: "Hide all overlays",
  privacyModeOn: "Turn on privacy mode",
  privacyModeOff: "Turn off privacy mode",
  bringOnScreen: "Bring overlays back on screen",
  saveLayout: "Save layout",
  openLayout: "Open layout",
  replaceLayout: "Replace layout",
  deleteLayout: "Delete layout",
};

/** What the user agrees to, one sentence for each reason to ask. */
export const REASON_TEXT: Record<ConsentReason, string> = {
  clickThrough: "Your clicks go through the overlay to whatever is under it.",
  interactive: "Your clicks and scrolling on the overlay reach the real window it shows.",
  noLongerPrivate:
    "The overlay is no longer marked as sensitive, so privacy mode does not hide it.",
  visibleInCaptures: "The overlay can be seen in recordings and shared screens.",
  showPrivate: "Something you marked as sensitive appears on your screen.",
  changePrivate: "An overlay marked as sensitive shows something else.",
  changeSource: "An overlay you opened shows something else.",
  rename: "An overlay you opened gets another name.",
  closeOverlay: "An overlay you opened is closed.",
  closePrivate:
    "An overlay marked as sensitive is closed. What it showed no longer counts as sensitive.",
  coverScreen: "Overlays cover more than half of a screen.",
  privacyModeOff: "Overlays marked as sensitive come back on your screen.",
  replaceOpenOverlays: "The overlays you have open are closed.",
  openPrivate: "The layout shows something you marked as sensitive.",
  replaceLayout: "What is saved in this layout now is lost.",
  deleteLayout: "The layout is deleted for good.",
  readTitles:
    "It can read the titles of your open windows and the names of your overlays until it disconnects. Titles can hold names of documents, websites or people.",
};

export const OUTCOME_TEXT: Record<AgentOutcome, string> = {
  done: "Done",
  allowed: "You allowed it",
  refused: "Not allowed",
  blocked: "Blocked by the app",
  failed: "Did not work",
};

export function questionTitle({ agent, deed }: ConsentRequest): string {
  return `${agent} wants to ${WISH[deed]}`;
}

export function deedText({ deed, subject }: AgentActivity): string {
  return subject ? `${DEED[deed]} "${subject}"` : DEED[deed];
}

export const WITHOUT_ASKING = [
  "Create overlays and change their place, size and look",
  "Hide overlays, and close the ones an agent created",
  "Turn on privacy mode",
  "Save new layouts and open saved ones",
];

export const ONLY_WITH_YOUR_OK = [
  "Let clicks pass through an overlay, or make it interactive",
  "Close, replace or rename overlays you opened",
  "Show anything you marked as sensitive, or turn off privacy mode",
  "Cover more than half of a screen",
  "Replace or delete a layout",
  "Read the titles of your windows",
];

export const NEVER = [
  "See what is on your screen or in an overlay",
  "Click or type for you",
  "Change your settings, shortcuts or license",
  "Turn off the emergency shortcut or this protection",
];
