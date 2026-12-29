import { Check, TriangleAlert } from "lucide-react";
import { type FormEvent, useId, useState } from "react";
import { Button, ConfirmDialog, PageHeader, Section } from "@/components/ui";
import type { Feature } from "@/ipc/bindings/Feature";
import type { LicenseDetails } from "@/ipc/bindings/LicenseDetails";
import { cn } from "@/lib/cn";
import { describeError } from "@/lib/errors";
import { formatDate } from "@/lib/format";
import { useLicenseStore } from "@/stores/license";
import { showToast } from "@/stores/toasts";

/** What each feature gives the user, in the order they are listed. */
const FEATURE_TEXT: Record<Feature, string> = {
  monitorCapture: "Overlays of a whole monitor",
  interactiveMode: "Interactive mode: use the original window through its overlay",
  agentControl: "Control by AI agents, with safety limits and your permission",
  savedLayouts: "Saved layouts",
  layoutRestore: "Your last layout back when the app starts",
  customization: "Corners, borders, shadow, background and fit",
  magnification: "Live magnification",
  customShortcuts: "Your own keyboard shortcuts",
  performanceControls: "Capture resolution and refresh control",
  snapping: "Snapping to screen edges and other overlays",
};

const FEATURES = Object.keys(FEATURE_TEXT) as Feature[];

const FREE_INCLUDES = [
  "Windows and screen regions, with cropping",
  "Always on top, resizing, transparency and click-through",
  "Freeze, privacy controls and emergency recovery",
];

function devicesText(count: number): string {
  return count === 1 ? "1 device" : `${count} devices`;
}

export function LicenseScreen() {
  const status = useLicenseStore((store) => store.status);

  if (!status) {
    return (
      <>
        <PageHeader title="License" />
        <p role="status" className="text-muted text-sm">
          Checking your license…
        </p>
      </>
    );
  }

  const { capabilities, license } = status;
  const pro = status.tier === "pro";
  // The app can also be sold without a free version; then nothing works without a key.
  const keyRequired = capabilities.maxOverlays === 0;
  const missing = FEATURES.filter((feature) => !capabilities.features.includes(feature));

  return (
    <>
      <PageHeader
        title="License"
        description={
          pro
            ? "You have Pro. Thank you for supporting the app."
            : keyRequired
              ? "Enter your license key to start using the app."
              : "You are using the free version. A license key unlocks Pro."
        }
      />

      {status.storedKeyRejected ? (
        <div
          role="alert"
          className="mb-6 flex items-start gap-2.5 rounded-lg border border-border bg-surface-raised px-3.5 py-2.5 text-sm"
        >
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden="true" />
          <p>
            <span className="font-medium">
              The key saved on this device is not accepted by this version of the app.{" "}
            </span>
            <span className="text-muted">
              Enter your key again. If that does not help, install the newest version.
            </span>
          </p>
        </div>
      ) : null}

      {license ? (
        <CurrentLicense license={license} />
      ) : (
        <EnterKey devices={status.devicesPerLicense} />
      )}

      {pro ? (
        <Section title="Included">
          <Included
            items={["As many overlays as you like", ...FEATURES.map((f) => FEATURE_TEXT[f])]}
          />
        </Section>
      ) : (
        <>
          <Section title={keyRequired ? "What you get" : "What Pro adds"}>
            <Included
              items={[
                "As many overlays as you like, from different sources at once",
                ...missing.map((feature) => FEATURE_TEXT[feature]),
              ]}
              highlight
            />
          </Section>
          {keyRequired ? null : (
            <Section title="In the free version">
              <Included
                items={[
                  capabilities.maxOverlays === 1
                    ? "One overlay at a time"
                    : `Up to ${capabilities.maxOverlays} overlays at a time`,
                  ...FREE_INCLUDES,
                  ...FEATURES.filter((feature) => capabilities.features.includes(feature)).map(
                    (feature) => FEATURE_TEXT[feature],
                  ),
                ]}
              />
            </Section>
          )}
        </>
      )}
    </>
  );
}

function Included({ items, highlight = false }: { items: string[]; highlight?: boolean }) {
  return (
    <ul className="grid grid-cols-2 gap-x-6 gap-y-2 rounded-lg border border-border px-3.5 py-3">
      {items.map((item) => (
        <li key={item} className="flex items-start gap-2 text-sm">
          <Check
            className={cn("mt-0.5 size-4 shrink-0", highlight ? "text-accent" : "text-muted")}
            aria-hidden="true"
          />
          {item}
        </li>
      ))}
    </ul>
  );
}

function CurrentLicense({ license }: { license: LicenseDetails }) {
  const remove = useLicenseStore((store) => store.remove);
  const [confirming, setConfirming] = useState(false);

  return (
    <Section
      title="Your license"
      actions={
        <Button size="sm" onClick={() => setConfirming(true)}>
          Remove from this device
        </Button>
      }
    >
      <dl
        data-selectable=""
        className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5 rounded-lg border border-border px-3.5 py-3"
      >
        <dt className="text-muted">Purchase number</dt>
        <dd>{license.number}</dd>
        <dt className="text-muted">Issued</dt>
        <dd>{formatDate(license.issuedAt)}</dd>
        <dt className="text-muted">Valid for</dt>
        <dd>Up to {devicesText(license.devices)} of yours, with no end date</dd>
      </dl>
      <p className="mt-2 text-muted text-xs">
        Name the purchase number when you ask for help. Never share the license key itself.
      </p>
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title="Remove the license from this device?"
        description="Do this when you move to another device. Your overlays, layouts, settings and shortcuts stay, but Pro features can no longer be switched on here. Keep your key: you need it to unlock Pro again."
        confirmLabel="Remove"
        onConfirm={() => {
          void remove().then((removed) => {
            if (removed) showToast({ title: "License removed from this device" });
          });
        }}
      />
    </Section>
  );
}

function EnterKey({ devices }: { devices: number }) {
  const id = useId();
  const activate = useLicenseStore((store) => store.activate);
  const [key, setKey] = useState("");
  const [error, setError] = useState<string>();
  const [checking, setChecking] = useState(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (key.trim() === "" || checking) return;
    setChecking(true);
    setError(undefined);
    try {
      await activate(key);
      showToast({ tone: "success", title: "Pro is unlocked" });
    } catch (failure) {
      setError(describeError(failure, "The key could not be checked. Try again."));
      setChecking(false);
    }
  }

  return (
    <Section title="Enter your license key">
      <form
        onSubmit={(event) => void submit(event)}
        className="rounded-lg border border-border px-3.5 py-3"
      >
        <label htmlFor={`${id}-key`} className="mb-1.5 block font-medium text-sm">
          License key
        </label>
        <textarea
          id={`${id}-key`}
          rows={3}
          value={key}
          spellCheck={false}
          autoComplete="off"
          placeholder="ULO1-…"
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? `${id}-error ${id}-help` : `${id}-help`}
          onChange={(event) => {
            setKey(event.target.value);
            setError(undefined);
          }}
          onKeyDown={(event) => {
            // A key has no line breaks of its own, so Enter submits it.
            if (event.key === "Enter") void submit(event);
          }}
          className={cn(
            "block w-full cursor-text resize-none rounded-md border bg-surface px-2.5 py-2 font-mono text-xs leading-relaxed placeholder:text-muted",
            error ? "border-danger" : "border-control",
          )}
        />
        {error ? (
          <p id={`${id}-error`} role="alert" className="mt-1.5 text-danger text-xs">
            {error}
          </p>
        ) : null}
        <div className="mt-3 flex items-end justify-between gap-6">
          <p id={`${id}-help`} className="text-muted text-xs">
            Paste the key you received when you bought Pro. It is checked on this computer and never
            sent anywhere. You may use it on up to {devicesText(devices)} of yours.
          </p>
          <Button type="submit" variant="primary" disabled={key.trim() === "" || checking}>
            Unlock Pro
          </Button>
        </div>
      </form>
    </Section>
  );
}
