import { Bot, Check, CirclePause, Plus, ShieldCheck, Trash2, TriangleAlert, X } from "lucide-react";
import { type ReactNode, useState } from "react";
import {
  Badge,
  type BadgeTone,
  Button,
  ConfirmDialog,
  EmptyState,
  IconButton,
  List,
  ListItem,
  PageHeader,
  Section,
  SettingRow,
  Switch,
} from "@/components/ui";
import type { AgentInfo } from "@/ipc/bindings/AgentInfo";
import type { AgentOutcome } from "@/ipc/bindings/AgentOutcome";
import type { AgentsStatus } from "@/ipc/commands";
import { formatDate, formatTime } from "@/lib/format";
import { useAgentsStore } from "@/stores/agents";
import { useSettingsStore } from "@/stores/settings";
import { AddAgentDialog } from "./AddAgentDialog";
import { deedText, NEVER, ONLY_WITH_YOUR_OK, OUTCOME_TEXT, WITHOUT_ASKING } from "./texts";

const OUTCOME_TONE: Record<AgentOutcome, BadgeTone> = {
  done: "neutral",
  allowed: "success",
  refused: "warning",
  blocked: "danger",
  failed: "warning",
};

/** Lets AI agents in, keeps an eye on them and throws them out again. */
export function AgentsScreen() {
  const on = useSettingsStore((store) => store.settings.agentControl);
  const update = useSettingsStore((store) => store.update);
  const status = useAgentsStore((store) => store.status);
  const unreadable = useAgentsStore((store) => store.unreadable);
  const reload = useAgentsStore((store) => store.reload);

  return (
    <>
      <PageHeader
        title="AI agents"
        description="Ask an AI agent on this computer, such as Claude Code, to set up overlays for you."
      />
      <ul className="mb-6 rounded-lg border border-border bg-surface">
        <SettingRow
          label="Let AI agents control the app"
          description="Only agents on this computer that you add below, and only while the app runs."
        >
          {({ labelId, descriptionId }) => (
            <Switch
              checked={on}
              onCheckedChange={(agentControl) => void update({ agentControl })}
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
            />
          )}
        </SettingRow>
      </ul>

      {status ? (
        <>
          <Trouble status={status} />
          <Agents agents={status.agents} on={on} />
          <Rules />
          <Activity activity={status.activity} />
        </>
      ) : unreadable ? (
        <EmptyState
          tone="error"
          icon={<TriangleAlert />}
          title="Your agents could not be read"
          description="Try again, or restart the app."
          action={<Button onClick={() => void reload()}>Try again</Button>}
        />
      ) : null}
    </>
  );
}

function Banner({
  icon,
  action,
  children,
}: {
  icon: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div
      role="alert"
      className="mb-6 flex items-center gap-3 rounded-lg border border-border bg-surface-raised px-3.5 py-2.5 text-sm"
    >
      <span className="shrink-0 text-warning [&_svg]:size-4">{icon}</span>
      <p className="min-w-0 flex-1">{children}</p>
      {action}
    </div>
  );
}

function Trouble({ status }: { status: AgentsStatus }) {
  const resume = useAgentsStore((store) => store.resume);
  if (status.access === "failed") {
    return (
      <Banner icon={<TriangleAlert aria-hidden="true" />}>
        <span className="font-medium">Agents cannot connect right now. </span>
        <span className="text-muted">
          Switch this off and on again. If that does not help, restart the app.
        </span>
      </Banner>
    );
  }
  if (status.paused && status.access === "on") {
    return (
      <Banner
        icon={<CirclePause aria-hidden="true" />}
        action={
          <Button size="sm" onClick={() => void resume()}>
            Let them go on
          </Button>
        }
      >
        <span className="font-medium">All agents are paused. </span>
        <span className="text-muted">
          Emergency recovery stopped them. They can do nothing until you let them go on.
        </span>
      </Banner>
    );
  }
  return null;
}

function agentDescription(agent: AgentInfo): string {
  const seen = agent.connected
    ? "Connected"
    : agent.lastSeenAt === null
      ? "Has not connected yet"
      : `Last connected ${formatDate(agent.lastSeenAt)}`;
  return agent.mayReadTitles ? `${seen} · May read window titles until it disconnects` : seen;
}

function Agents({ agents, on }: { agents: AgentInfo[]; on: boolean }) {
  const remove = useAgentsStore((store) => store.remove);
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<AgentInfo>();
  const addButton = (
    <Button size="sm" onClick={() => setAdding(true)}>
      <Plus aria-hidden="true" />
      Add an agent
    </Button>
  );

  return (
    <Section title="Your agents" actions={agents.length > 0 ? addButton : undefined}>
      {agents.length === 0 ? (
        <EmptyState
          icon={<Bot />}
          title="No agents yet"
          description={
            on
              ? "Add one to get a key and the steps to connect it."
              : "Switch agents on above, then add one to get a key and the steps to connect it."
          }
          action={addButton}
        />
      ) : (
        <List label="Your agents">
          {agents.map((agent) => (
            <ListItem
              key={agent.id}
              leading={<Bot className="size-4" aria-hidden="true" />}
              title={agent.name}
              description={agentDescription(agent)}
              actions={
                <IconButton label={`Remove ${agent.name}`} onClick={() => setRemoving(agent)}>
                  <Trash2 aria-hidden="true" />
                </IconButton>
              }
            />
          ))}
        </List>
      )}
      {adding ? <AddAgentDialog onClose={() => setAdding(false)} /> : null}
      <ConfirmDialog
        open={removing !== undefined}
        onOpenChange={(open) => {
          if (!open) setRemoving(undefined);
        }}
        title={`Remove ${removing?.name ?? "agent"}?`}
        description="It is disconnected at once and its key stops working. Overlays it created stay open."
        confirmLabel="Remove"
        onConfirm={() => {
          if (removing) void remove(removing.id);
        }}
      />
    </Section>
  );
}

function Rules() {
  return (
    <Section
      title="How you are protected"
      description="The app itself keeps to these rules, whatever the agent tries."
    >
      <div className="grid grid-cols-3 divide-x divide-border rounded-lg border border-border text-sm">
        <Rule
          title="Without asking"
          icon={<Check className="text-success" aria-hidden="true" />}
          items={WITHOUT_ASKING}
        />
        <Rule
          title="Only if you allow it"
          icon={<ShieldCheck className="text-accent" aria-hidden="true" />}
          items={ONLY_WITH_YOUR_OK}
        />
        <Rule title="Never" icon={<X className="text-danger" aria-hidden="true" />} items={NEVER} />
      </div>
    </Section>
  );
}

function Rule({ title, icon, items }: { title: string; icon: ReactNode; items: string[] }) {
  return (
    <div className="px-3.5 py-3">
      <h3 className="mb-2 flex items-center gap-1.5 font-medium [&_svg]:size-4">
        {icon}
        {title}
      </h3>
      <ul className="space-y-1.5 text-muted text-xs">
        {items.map((item) => (
          <li key={item}>{item}</li>
        ))}
      </ul>
    </div>
  );
}

function Activity({ activity }: { activity: AgentsStatus["activity"] }) {
  return (
    <Section
      title="What agents did"
      description="Since the app was started. This list is not saved anywhere."
    >
      {activity.length === 0 ? (
        <p className="rounded-lg border border-border px-3.5 py-3 text-muted text-sm">
          Nothing so far.
        </p>
      ) : (
        <List label="What agents did" className="max-h-96 overflow-y-auto">
          {activity.map((entry) => (
            <ListItem
              key={entry.id}
              title={deedText(entry)}
              description={`${entry.agent} · ${formatTime(entry.at)}`}
              actions={
                <Badge tone={OUTCOME_TONE[entry.outcome]}>{OUTCOME_TEXT[entry.outcome]}</Badge>
              }
            />
          ))}
        </List>
      )}
    </Section>
  );
}
