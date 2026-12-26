import { type InputHTMLAttributes, type Ref, useId } from "react";
import { cn } from "@/lib/cn";

export interface TextFieldProps extends Omit<InputHTMLAttributes<HTMLInputElement>, "id"> {
  label: string;
  /** Shown under the field and announced. Marks the field as invalid. */
  error?: string;
  ref?: Ref<HTMLInputElement>;
}

export function TextField({ label, error, className, ...props }: TextFieldProps) {
  const id = useId();
  const errorId = `${id}-error`;
  return (
    <div className={className}>
      <label htmlFor={id} className="mb-1.5 block font-medium text-sm">
        {label}
      </label>
      <input
        id={id}
        type="text"
        aria-invalid={error ? true : undefined}
        aria-describedby={error ? errorId : undefined}
        className={cn(
          "h-8 w-full cursor-text rounded-md border bg-surface px-2.5 text-sm placeholder:text-muted",
          error ? "border-danger" : "border-border-strong",
        )}
        {...props}
      />
      {error ? (
        <p id={errorId} role="alert" className="mt-1.5 text-danger text-xs">
          {error}
        </p>
      ) : null}
    </div>
  );
}
