/**
 * Puts text on the clipboard. `element` shows the same text: where the
 * webview offers no clipboard, it is selected and copied the old way.
 * Resolves with whether it worked.
 */
export async function copyText(text: string, element: HTMLElement): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Also when `clipboard` is missing.
  }
  try {
    window.getSelection()?.selectAllChildren(element);
    return document.execCommand("copy");
  } catch {
    return false;
  }
}
