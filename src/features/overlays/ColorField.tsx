import { useMemo, useRef, useState } from "react";
import type { Color } from "@/ipc/bindings/Color";
import { latestOnly } from "@/lib/latestOnly";

function toHex({ r, g, b }: Color): string {
  return `#${[r, g, b].map((part) => part.toString(16).padStart(2, "0")).join("")}`;
}

/** The colour a hex text names, with the transparency of `like`. */
function fromHex(hex: string, like: Color): Color {
  const part = (start: number) => Number.parseInt(hex.slice(start, start + 2), 16);
  return { r: part(1), g: part(3), b: part(5), a: like.a };
}

export interface ColorFieldProps {
  labelId: string;
  value: Color;
  onSend: (value: Color) => Promise<unknown>;
}

/** The system's colour picker. It reports every step while the user drags in it. */
export function ColorField({ labelId, value, onSend }: ColorFieldProps) {
  const [picked, setPicked] = useState<string>();
  const latest = useRef({ value, onSend });
  latest.current = { value, onSend };
  const send = useMemo(
    () => latestOnly((hex: string) => latest.current.onSend(fromHex(hex, latest.current.value))),
    [],
  );
  return (
    <input
      type="color"
      aria-labelledby={labelId}
      value={picked ?? toHex(value)}
      onChange={async (event) => {
        const hex = event.target.value;
        setPicked(hex);
        await send(hex);
        // Back to the engine's value, unless another colour was picked meanwhile.
        setPicked((current) => (current === hex ? undefined : current));
      }}
      className="h-7 w-11 rounded-md border border-border-strong bg-surface p-0.5"
    />
  );
}
