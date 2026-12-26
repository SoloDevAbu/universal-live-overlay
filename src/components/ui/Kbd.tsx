import { isMac } from "@/lib/platform";
import { type Shortcut, shortcutKeys, shortcutSpoken } from "@/lib/shortcut";

/** A keyboard shortcut drawn as key caps, with a spoken form for screen readers. */
export function ShortcutKeys({ shortcut }: { shortcut: Shortcut }) {
  const mac = isMac();
  return (
    <span className="inline-flex items-center">
      <span className="sr-only">{shortcutSpoken(shortcut, mac)}</span>
      <span aria-hidden="true" className="inline-flex items-center gap-1">
        {/* The parts of one shortcut are distinct, so each works as its own key. */}
        {shortcutKeys(shortcut, mac).map((key) => (
          <kbd
            key={key}
            className="inline-flex h-6 min-w-6 items-center justify-center rounded-md border border-border-strong bg-surface-raised px-1.5 font-medium font-sans text-xs"
          >
            {key}
          </kbd>
        ))}
      </span>
    </span>
  );
}
