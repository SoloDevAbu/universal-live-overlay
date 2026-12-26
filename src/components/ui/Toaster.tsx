import { CircleAlert, CircleCheck, Info, X } from "lucide-react";
import { Toast as RadixToast } from "radix-ui";
import { cn } from "@/lib/cn";
import { type ToastTone, useToastsStore } from "@/stores/toasts";

const ICONS: Record<ToastTone, typeof Info> = {
  info: Info,
  success: CircleCheck,
  error: CircleAlert,
};

const ICON_COLORS: Record<ToastTone, string> = {
  info: "text-muted",
  success: "text-success",
  error: "text-danger",
};

/**
 * Renders the messages in the toast store. Mounted once, in the app root.
 * Messages are announced by screen readers and close on their own; errors
 * stay longer. F8 moves keyboard focus to the messages.
 */
export function Toaster() {
  const toasts = useToastsStore((state) => state.toasts);
  const dismiss = useToastsStore((state) => state.dismiss);

  return (
    <RadixToast.Provider label="Notification" duration={4000} swipeDirection="right">
      {toasts.map((toast) => {
        const Icon = ICONS[toast.tone];
        return (
          <RadixToast.Root
            key={toast.id}
            type={toast.tone === "error" ? "foreground" : "background"}
            duration={toast.tone === "error" ? 8000 : undefined}
            onOpenChange={(open) => {
              if (!open) dismiss(toast.id);
            }}
            className="flex animate-pop-in items-start gap-2.5 rounded-lg border border-border bg-surface p-3 shadow-popover"
          >
            <Icon
              className={cn("mt-0.5 size-4 shrink-0", ICON_COLORS[toast.tone])}
              aria-hidden="true"
            />
            <div className="min-w-0 flex-1">
              <RadixToast.Title className="font-medium text-sm">{toast.title}</RadixToast.Title>
              {toast.description ? (
                <RadixToast.Description className="mt-0.5 text-muted text-xs">
                  {toast.description}
                </RadixToast.Description>
              ) : null}
            </div>
            <RadixToast.Close
              aria-label="Dismiss"
              className="-mt-0.5 -mr-0.5 inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted hover:bg-surface-hover hover:text-text"
            >
              <X className="size-3.5" aria-hidden="true" />
            </RadixToast.Close>
          </RadixToast.Root>
        );
      })}
      <RadixToast.Viewport className="fixed right-4 bottom-4 z-[60] flex w-80 max-w-[calc(100vw-2rem)] flex-col gap-2 outline-none" />
    </RadixToast.Provider>
  );
}
