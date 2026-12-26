import { type ReactNode, useId } from "react";

export interface SettingRowProps {
  label: string;
  description?: ReactNode;
  /**
   * Renders the control. Pass the ids on so the control is named by the
   * label and described by the description.
   */
  children: (ids: { labelId: string; descriptionId: string | undefined }) => ReactNode;
}

/** One setting: its name and explanation at the left, its control at the right. */
export function SettingRow({ label, description, children }: SettingRowProps) {
  const id = useId();
  const labelId = `${id}-label`;
  const descriptionId = description ? `${id}-description` : undefined;
  return (
    <li className="flex min-h-13 items-center justify-between gap-6 px-3.5 py-2.5">
      <div className="min-w-0">
        <div id={labelId} className="font-medium">
          {label}
        </div>
        {description ? (
          <div id={descriptionId} className="text-muted text-xs">
            {description}
          </div>
        ) : null}
      </div>
      <div className="flex shrink-0 items-center gap-3">{children({ labelId, descriptionId })}</div>
    </li>
  );
}
