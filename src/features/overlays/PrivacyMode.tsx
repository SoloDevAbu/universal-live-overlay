import { useEffect, useState } from "react";
import { SettingRow, Switch } from "@/components/ui";
import { getPrivacyMode, setPrivacyMode } from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { showToast } from "@/stores/toasts";

/** Hides every overlay marked as sensitive, all at once, until it is switched off. */
export function PrivacyMode() {
  // `undefined` until the engine has said what it is.
  const [on, setOn] = useState<boolean>();

  useEffect(() => {
    let current = true;
    getPrivacyMode().then(
      (value) => {
        // A switch that was already used knows better.
        if (current) setOn((known) => known ?? value);
      },
      () => {
        // Without an answer the switch stays disabled.
      },
    );
    return () => {
      current = false;
    };
  }, []);

  async function change(next: boolean) {
    setOn(next);
    try {
      setOn(await setPrivacyMode(next));
    } catch (error) {
      showToast({
        tone: "error",
        title: "Privacy mode did not work as it should",
        description: describeError(error),
      });
      // It may be on all the same, with an overlay that could not be hidden.
      setOn(await getPrivacyMode().catch(() => !next));
    }
  }

  return (
    <ul className="mb-5 rounded-lg border border-border">
      <SettingRow
        label="Privacy mode"
        description="Hides every overlay marked as sensitive until you turn it off."
      >
        {({ labelId, descriptionId }) => (
          <Switch
            aria-labelledby={labelId}
            aria-describedby={descriptionId}
            checked={on ?? false}
            disabled={on === undefined}
            onCheckedChange={(next) => void change(next)}
          />
        )}
      </SettingRow>
    </ul>
  );
}
