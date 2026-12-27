import type { Appearance } from "@/ipc/bindings/Appearance";

/**
 * Applies the appearance choice to the document. "system" removes the
 * attribute so the stylesheet follows the operating system.
 */
export function applyTheme(theme: Appearance): void {
  const root = document.documentElement;
  if (theme === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", theme);
}
