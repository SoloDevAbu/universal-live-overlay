import { Check, Copy } from "lucide-react";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Button, Dialog, SegmentedControl, TextField } from "@/components/ui";
import type { AddedAgent } from "@/ipc/commands";
import { copyText } from "@/lib/clipboard";
import { describeError } from "@/lib/errors";
import { AGENT_NAME_MAX_LENGTH, useAgentsStore } from "@/stores/agents";
import { useSettingsStore } from "@/stores/settings";
import { showToast } from "@/stores/toasts";
import { CLAUDE_CODE_REMOVE, claudeCodeCommand, jsonConfiguration } from "./setup";

const SETUPS = [
  { value: "claudeCode", label: "Claude Code" },
  { value: "other", label: "Other agents" },
] as const;

/** Gives an agent a key and shows how to connect it. Mounted only while open. */
export function AddAgentDialog({ onClose }: { onClose: () => void }) {
  const [added, setAdded] = useState<{ name: string; agent: AddedAgent }>();
  const onOpenChange = (open: boolean) => {
    if (!open) onClose();
  };
  if (added) {
    return (
      <Dialog
        open
        onOpenChange={onOpenChange}
        title={`Connect ${added.name}`}
        description="This holds the key of this agent. It is shown only now, so set the agent up before you close this. Do not share it."
        footer={
          <Button variant="primary" onClick={onClose}>
            Done
          </Button>
        }
      >
        <Setup agent={added.agent} />
      </Dialog>
    );
  }
  return (
    <Dialog
      open
      onOpenChange={onOpenChange}
      title="Add an agent"
      description="Each agent gets a key of its own, which you can take away at any time."
    >
      <NameForm onClose={onClose} onAdded={(name, agent) => setAdded({ name, agent })} />
    </Dialog>
  );
}

interface NameFormProps {
  onClose: () => void;
  onAdded: (name: string, agent: AddedAgent) => void;
}

function NameForm({ onClose, onAdded }: NameFormProps) {
  const add = useAgentsStore((store) => store.add);
  const [name, setName] = useState("");
  const [error, setError] = useState<string>();
  const busy = useRef(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    const trimmed = name.trim();
    if (busy.current) return;
    if (trimmed === "") {
      setError("Enter a name.");
      return;
    }
    busy.current = true;
    try {
      onAdded(trimmed, await add(trimmed));
    } catch (reason) {
      setError(describeError(reason));
    } finally {
      busy.current = false;
    }
  }

  return (
    <form onSubmit={(event) => void submit(event)} noValidate>
      <TextField
        label="Name"
        placeholder="Claude Code"
        value={name}
        maxLength={AGENT_NAME_MAX_LENGTH}
        error={error}
        onChange={(event) => {
          setName(event.target.value);
          setError(undefined);
        }}
      />
      <p className="mt-1.5 text-muted text-xs">
        You see this name when the agent asks for your permission.
      </p>
      <div className="mt-5 flex justify-end gap-2">
        <Button onClick={onClose}>Cancel</Button>
        <Button type="submit" variant="primary">
          Add
        </Button>
      </div>
    </form>
  );
}

function Setup({ agent }: { agent: AddedAgent }) {
  const [setup, setSetup] = useState<(typeof SETUPS)[number]["value"]>("claudeCode");
  const [copied, setCopied] = useState(false);
  const codeRef = useRef<HTMLPreElement>(null);
  const copyRef = useRef<HTMLButtonElement>(null);
  const on = useSettingsStore((store) => store.settings.agentControl);
  const text = setup === "claudeCode" ? claudeCodeCommand(agent) : jsonConfiguration(agent);

  // The field that had the focus is gone. This is what comes next.
  useEffect(() => copyRef.current?.focus(), []);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);

  async function copy() {
    if (codeRef.current && (await copyText(text, codeRef.current))) {
      setCopied(true);
    } else {
      showToast({
        tone: "error",
        title: "This could not be copied",
        description: "Select the text and copy it yourself.",
      });
    }
  }

  return (
    <>
      <SegmentedControl
        label="Agent"
        value={setup}
        options={SETUPS}
        onValueChange={(next) => {
          setSetup(next);
          setCopied(false);
        }}
      />
      <p className="mt-3 mb-1.5 text-sm">
        {setup === "claudeCode"
          ? "Run this in a terminal, then start Claude Code again:"
          : "Add this to the MCP servers in the settings of your agent, then start it again:"}
      </p>
      <pre
        ref={codeRef}
        data-selectable=""
        // biome-ignore lint/a11y/noNoninteractiveTabindex: it scrolls, so the keyboard has to reach it
        tabIndex={0}
        className="max-h-56 overflow-auto whitespace-pre-wrap break-all rounded-md border border-border bg-surface-sunken p-3 font-mono text-xs leading-relaxed"
      >
        {text}
      </pre>
      <Button ref={copyRef} size="sm" className="mt-2" onClick={() => void copy()}>
        {copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
        {copied ? "Copied" : "Copy"}
      </Button>
      {setup === "claudeCode" ? (
        <p className="mt-3 text-muted text-xs">
          If it says that the name already exists, run this first:{" "}
          <code data-selectable="" className="font-mono">
            {CLAUDE_CODE_REMOVE}
          </code>
        </p>
      ) : null}
      {on ? null : (
        <p className="mt-3 text-muted text-xs">
          AI agents are switched off. Switch them on, or this agent cannot connect.
        </p>
      )}
    </>
  );
}
