import { Slider as RadixSlider } from "radix-ui";
import { cn } from "@/lib/cn";

export interface SliderProps {
  value: number;
  onValueChange: (value: number) => void;
  /** Called once when the user lets go, for work that should not run on every step. */
  onValueCommit?: (value: number) => void;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  /** Name of the value being set, for screen readers. */
  label: string;
  /** Spoken form of the value, for example "80 percent". */
  valueText?: string;
  /** Sets the width. Fills its container when omitted. */
  className?: string;
}

export function Slider({
  value,
  onValueChange,
  onValueCommit,
  min = 0,
  max = 100,
  step = 1,
  disabled,
  label,
  valueText,
  className = "w-full",
}: SliderProps) {
  return (
    <RadixSlider.Root
      value={[value]}
      onValueChange={([next]) => {
        if (next !== undefined) onValueChange(next);
      }}
      onValueCommit={([next]) => {
        if (next !== undefined) onValueCommit?.(next);
      }}
      min={min}
      max={max}
      step={step}
      disabled={disabled}
      className={cn(
        "relative flex h-5 touch-none items-center data-[disabled]:opacity-50",
        className,
      )}
    >
      <RadixSlider.Track className="ulo-slider-track relative h-1 grow rounded-full bg-control">
        <RadixSlider.Range className="ulo-slider-range absolute h-full rounded-full bg-accent" />
      </RadixSlider.Track>
      <RadixSlider.Thumb
        aria-label={label}
        aria-valuetext={valueText}
        className="block size-4 rounded-full border border-control bg-white shadow-sm"
      />
    </RadixSlider.Root>
  );
}
