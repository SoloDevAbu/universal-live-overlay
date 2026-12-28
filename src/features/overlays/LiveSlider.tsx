import { useMemo, useRef, useState } from "react";
import { Slider } from "@/components/ui";
import { latestOnly } from "@/lib/latestOnly";

export interface LiveSliderProps {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  /** After the number, for example "%". */
  unit?: string;
  /** The unit as a word, for screen readers. */
  unitName: string;
  /** Sends a value to the engine. Resolves when the engine has answered. */
  onSend: (value: number) => Promise<unknown>;
}

/**
 * A slider for a value the engine owns. While it is held it shows where the
 * hand is and not the engine's answers, which trail behind by a few steps,
 * and one request is under way at a time, so the engine cannot apply an
 * earlier step after the last one.
 */
export function LiveSlider({
  label,
  value,
  min,
  max,
  step = 1,
  unit = "",
  unitName,
  onSend,
}: LiveSliderProps) {
  const [dragged, setDragged] = useState<number>();
  const sendRef = useRef(onSend);
  sendRef.current = onSend;
  const send = useMemo(() => latestOnly((next: number) => sendRef.current(next)), []);
  // Letting go reports the value of the last step again: it is sent only once.
  const sent = useRef<{ value: number; done: Promise<void> }>(undefined);
  const shown = dragged ?? value;

  function sendOnce(next: number): Promise<void> {
    if (sent.current?.value !== next) sent.current = { value: next, done: send(next) };
    return sent.current.done;
  }

  return (
    <>
      <Slider
        label={label}
        className="w-40"
        min={min}
        max={max}
        step={step}
        value={shown}
        valueText={`${shown} ${unitName}`}
        onValueChange={(next) => {
          setDragged(next);
          void sendOnce(next);
        }}
        onValueCommit={async (next) => {
          await sendOnce(next);
          // Unless the slider was taken up again meanwhile.
          if (sent.current?.value !== next) return;
          sent.current = undefined;
          setDragged(undefined);
        }}
      />
      <span className="w-12 text-right text-muted text-xs tabular-nums">
        {shown}
        {unit}
      </span>
    </>
  );
}
