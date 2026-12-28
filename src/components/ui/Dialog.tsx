import { X } from "lucide-react";
import { Dialog as RadixDialog } from "radix-ui";
import { type ReactNode, useRef } from "react";
import { Button, type ButtonVariant } from "./Button";

export interface DialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  /** One or two sentences under the title. Read out when the dialog opens. */
  description?: ReactNode;
  children?: ReactNode;
  /** Buttons, right-aligned. Put the main action last. */
  footer?: ReactNode;
}

/**
 * A modal dialog. When it opens, focus moves to its first control (a field,
 * or Cancel in a confirmation), stays inside while it is open, and returns to
 * the control that opened it. Escape closes it.
 */
export function Dialog({ open, onOpenChange, title, description, children, footer }: DialogProps) {
  // The dialog is opened from state, not from a Radix trigger, so it has to
  // remember for itself where focus was.
  const openerRef = useRef<Element | null>(null);

  return (
    <RadixDialog.Root open={open} onOpenChange={onOpenChange}>
      <RadixDialog.Portal>
        <RadixDialog.Overlay className="fixed inset-0 z-40 animate-fade-in bg-scrim" />
        <RadixDialog.Content
          // Without a description Radix asks for this to be explicit.
          {...(description ? {} : { "aria-describedby": undefined })}
          onOpenAutoFocus={() => {
            openerRef.current = document.activeElement;
          }}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            const opener = openerRef.current;
            // The opener can be gone, for example the row that was just deleted.
            // Focus then goes to the screen's heading instead of being lost.
            const target =
              opener instanceof HTMLElement && opener.isConnected
                ? opener
                : document.querySelector<HTMLElement>("main h1");
            target?.focus();
          }}
          className="-translate-x-1/2 -translate-y-1/2 fixed top-1/2 left-1/2 z-50 max-h-[calc(100vh-2rem)] w-[min(28rem,calc(100vw-2rem))] overflow-y-auto animate-pop-in rounded-xl border border-border bg-surface p-5 shadow-popover"
        >
          <RadixDialog.Title className="pr-8 font-semibold text-base">{title}</RadixDialog.Title>
          {description ? (
            <RadixDialog.Description className="mt-1.5 text-muted text-sm">
              {description}
            </RadixDialog.Description>
          ) : null}
          {children ? <div className="mt-4">{children}</div> : null}
          {footer ? <div className="mt-5 flex justify-end gap-2">{footer}</div> : null}
          {/* Last in the document so opening focus lands on the content or on Cancel, not here. */}
          <RadixDialog.Close
            aria-label="Close"
            className="absolute top-3.5 right-3.5 inline-flex size-7 items-center justify-center rounded-md text-muted hover:bg-surface-hover hover:text-text"
          >
            <X className="size-4" aria-hidden="true" />
          </RadixDialog.Close>
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
}

export interface ConfirmDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description: ReactNode;
  confirmLabel: string;
  confirmVariant?: ButtonVariant;
  onConfirm: () => void;
}

/** Asks before an action that cannot be undone. */
export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel,
  confirmVariant = "danger",
  onConfirm,
}: ConfirmDialogProps) {
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={title}
      description={description}
      footer={
        <>
          <Button onClick={() => onOpenChange(false)}>Cancel</Button>
          <Button
            variant={confirmVariant}
            onClick={() => {
              onConfirm();
              onOpenChange(false);
            }}
          >
            {confirmLabel}
          </Button>
        </>
      }
    />
  );
}
