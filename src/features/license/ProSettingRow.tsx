import { Button, SettingRow, type SettingRowProps } from "@/components/ui";
import type { Feature } from "@/ipc/bindings/Feature";
import { useIncludes } from "@/stores/license";
import { ProLink } from "./ProLink";

export interface ProSettingRowProps extends SettingRowProps {
  feature: Feature;
  /**
   * Puts the setting back to its default. Give it while the setting is not at
   * its default: without Pro the user can still go back, for example after
   * taking the license off this device.
   */
  onReset?: (() => void) | undefined;
}

/** A setting that belongs to `feature`: its control, or a link to the license screen. */
export function ProSettingRow({ feature, onReset, children, ...row }: ProSettingRowProps) {
  const included = useIncludes(feature);
  return (
    <SettingRow {...row}>
      {included
        ? children
        : () => (
            <>
              {onReset ? (
                <Button size="sm" aria-label={`Reset ${row.label}`} onClick={onReset}>
                  Reset
                </Button>
              ) : null}
              <ProLink label={row.label} />
            </>
          )}
    </SettingRow>
  );
}
