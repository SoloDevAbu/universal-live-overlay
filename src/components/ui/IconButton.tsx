import type { ButtonHTMLAttributes, ReactNode, Ref } from "react";
import { cn } from "@/lib/cn";
import { type ButtonVariant, buttonClasses } from "./Button";
import { Tooltip } from "./Tooltip";

export interface IconButtonProps
  extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "aria-label" | "children"> {
  /** What the button does. Read by screen readers and shown as the tooltip. */
  label: string;
  variant?: ButtonVariant;
  ref?: Ref<HTMLButtonElement>;
  /** The icon. */
  children: ReactNode;
}

/** A button that shows only an icon. The label is required so it is never unnamed. */
export function IconButton({
  label,
  variant = "ghost",
  className,
  children,
  ...props
}: IconButtonProps) {
  return (
    <Tooltip content={label}>
      <button
        type="button"
        aria-label={label}
        className={cn(buttonClasses(variant, "md"), "w-8 px-0", className)}
        {...props}
      >
        {children}
      </button>
    </Tooltip>
  );
}
