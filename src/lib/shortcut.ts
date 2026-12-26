/**
 * Keyboard shortcut values as the screens store and show them.
 *
 * A shortcut is a string such as "Ctrl+Shift+H": modifiers in a fixed order,
 * then one key. Keys are named after their physical position (KeyboardEvent.code),
 * so a shortcut does not change with the keyboard language.
 */
export type Shortcut = string;

const MODIFIERS = ["Ctrl", "Alt", "Shift", "Meta"] as const;
type Modifier = (typeof MODIFIERS)[number];

const NAMED_KEYS: Record<string, string> = {
  Space: "Space",
  Enter: "Enter",
  Backspace: "Backspace",
  Delete: "Delete",
  Insert: "Insert",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Backquote: "`",
};

function keyName(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
  return NAMED_KEYS[code] ?? null;
}

type KeyInput = Pick<KeyboardEvent, "code" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey">;

/**
 * The shortcut a key press describes, or null while it is not complete:
 * modifiers alone, an unsupported key, or a plain key without Ctrl, Alt or
 * Meta (a global shortcut on a plain or Shift-only key would block typing).
 * Function keys are accepted on their own.
 */
export function shortcutFromEvent(event: KeyInput): Shortcut | null {
  const key = keyName(event.code);
  if (!key) return null;
  const isFunctionKey = /^F\d+$/.test(key);
  if (!isFunctionKey && !event.ctrlKey && !event.altKey && !event.metaKey) return null;

  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Meta");
  parts.push(key);
  return parts.join("+");
}

const MAC_LABELS: Record<Modifier, string> = { Ctrl: "⌃", Alt: "⌥", Shift: "⇧", Meta: "⌘" };
const PC_LABELS: Record<Modifier, string> = {
  Ctrl: "Ctrl",
  Alt: "Alt",
  Shift: "Shift",
  Meta: "Win",
};
const MAC_NAMES: Record<Modifier, string> = {
  Ctrl: "Control",
  Alt: "Option",
  Shift: "Shift",
  Meta: "Command",
};
const PC_NAMES: Record<Modifier, string> = {
  Ctrl: "Control",
  Alt: "Alt",
  Shift: "Shift",
  Meta: "Windows",
};

function isModifier(part: string): part is Modifier {
  return (MODIFIERS as readonly string[]).includes(part);
}

/** The key caps to show for a shortcut, in order. */
export function shortcutKeys(shortcut: Shortcut, mac: boolean): string[] {
  const labels = mac ? MAC_LABELS : PC_LABELS;
  return shortcut.split("+").map((part) => (isModifier(part) ? labels[part] : part));
}

/** The shortcut in words, for screen readers: "Control plus Shift plus H". */
export function shortcutSpoken(shortcut: Shortcut, mac: boolean): string {
  const names = mac ? MAC_NAMES : PC_NAMES;
  return shortcut
    .split("+")
    .map((part) => (isModifier(part) ? names[part] : part))
    .join(" plus ");
}
