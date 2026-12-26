/**
 * Whether the app runs on macOS. Used only for presentation (modifier key
 * names and symbols), so reading the user agent is enough and works before
 * the native side has answered.
 */
export function isMac(): boolean {
  return /Mac/i.test(navigator.userAgent);
}
