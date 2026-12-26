import { Check, ChevronDown } from "lucide-react";
import { Select as RadixSelect } from "radix-ui";
import { cn } from "@/lib/cn";

export interface SelectOption<T extends string> {
  value: T;
  label: string;
  disabled?: boolean;
}

export interface SelectProps<T extends string> {
  value: T;
  onValueChange: (value: T) => void;
  options: ReadonlyArray<SelectOption<T>>;
  disabled?: boolean;
  id?: string;
  /** Name the select with one of these, or with a <label htmlFor>. */
  "aria-label"?: string;
  "aria-labelledby"?: string;
  className?: string;
}

export function Select<T extends string>({
  value,
  onValueChange,
  options,
  disabled,
  id,
  className,
  ...aria
}: SelectProps<T>) {
  return (
    <RadixSelect.Root
      value={value}
      onValueChange={(next) => onValueChange(next as T)}
      disabled={disabled}
    >
      <RadixSelect.Trigger
        id={id}
        className={cn(
          "inline-flex h-8 min-w-32 items-center justify-between gap-2 rounded-md border border-border-strong",
          "bg-surface px-2.5 text-sm hover:bg-surface-hover disabled:opacity-50",
          className,
        )}
        {...aria}
      >
        <RadixSelect.Value />
        <RadixSelect.Icon>
          <ChevronDown className="size-4 text-muted" aria-hidden="true" />
        </RadixSelect.Icon>
      </RadixSelect.Trigger>
      <RadixSelect.Portal>
        <RadixSelect.Content
          position="popper"
          sideOffset={4}
          className="z-50 min-w-(--radix-select-trigger-width) animate-fade-in rounded-md border border-border bg-surface p-1 shadow-popover"
        >
          <RadixSelect.Viewport>
            {options.map((option) => (
              <RadixSelect.Item
                key={option.value}
                value={option.value}
                disabled={option.disabled}
                className={cn(
                  "relative flex h-7 items-center rounded-sm pr-2 pl-7 text-sm outline-none",
                  "data-[highlighted]:bg-accent-soft data-[disabled]:opacity-50",
                )}
              >
                <RadixSelect.ItemIndicator className="absolute left-2">
                  <Check className="size-3.5" aria-hidden="true" />
                </RadixSelect.ItemIndicator>
                <RadixSelect.ItemText>{option.label}</RadixSelect.ItemText>
              </RadixSelect.Item>
            ))}
          </RadixSelect.Viewport>
        </RadixSelect.Content>
      </RadixSelect.Portal>
    </RadixSelect.Root>
  );
}
