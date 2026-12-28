import { DropdownMenu } from "radix-ui";
import { type ReactNode, useRef } from "react";

export interface MenuItem {
  label: string;
  icon?: ReactNode;
  disabled?: boolean;
  onSelect: () => void;
}

export interface MenuProps {
  /** The button that opens the menu. */
  trigger: ReactNode;
  items: readonly MenuItem[];
}

/** A small menu of actions under a button. */
export function Menu({ trigger, items }: MenuProps) {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const chosen = useRef<() => void>(undefined);

  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger ref={triggerRef} asChild>
        {trigger}
      </DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Content
          align="end"
          sideOffset={4}
          // The action runs once the menu is gone and focus is back on its
          // button, so a dialog it opens returns focus there and not to an
          // item that no longer exists.
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            triggerRef.current?.focus();
            const action = chosen.current;
            chosen.current = undefined;
            action?.();
          }}
          className="z-50 min-w-48 animate-pop-in rounded-lg border border-border bg-surface p-1 shadow-popover"
        >
          {items.map(({ label, icon, disabled, onSelect }) => (
            <DropdownMenu.Item
              key={label}
              disabled={disabled ?? false}
              onSelect={() => {
                chosen.current = onSelect;
              }}
              className="flex cursor-default select-none items-center gap-2.5 rounded-md px-2.5 py-1.5 text-sm outline-none data-[disabled]:opacity-50 data-[highlighted]:bg-surface-hover [&_svg]:size-4 [&_svg]:text-muted"
            >
              {icon}
              {label}
            </DropdownMenu.Item>
          ))}
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}
