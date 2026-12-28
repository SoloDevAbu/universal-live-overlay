import { ArrowRight, Layers, LayoutGrid } from "lucide-react";
import { Link } from "react-router";
import { Button, EmptyState, List, ListItem, PageHeader, Section } from "@/components/ui";
import { useRestoreLayout } from "@/features/layouts/useRestoreLayout";
import {
  OverlayStateBadge,
  SOURCE_KIND_ICONS,
  SOURCE_KIND_LABELS,
  type SourceKind,
  sourceKindOf,
} from "@/features/overlays/presentation";
import { formatDate, overlayCountText } from "@/lib/format";
import { byLastUse, useLayoutsStore } from "@/stores/layouts";
import { useIncludes } from "@/stores/license";
import { useOverlayList } from "@/stores/overlays";

const QUICK_CAPTURES: ReadonlyArray<{ kind: SourceKind; title: string; description: string }> = [
  { kind: "window", title: "Window", description: "Mirror an app window, or part of it." },
  { kind: "region", title: "Screen region", description: "Draw a rectangle on any screen." },
  { kind: "monitor", title: "Monitor", description: "Show a whole display on another one." },
];

const RECENT_LAYOUTS = 3;
const VISIBLE_OVERLAYS = 5;

export function HomeScreen() {
  const overlays = useOverlayList();
  const layouts = useLayoutsStore((store) => store.layouts);
  const { restore, dialog } = useRestoreLayout();
  const hasLayouts = useIncludes("savedLayouts");

  return (
    <>
      <PageHeader
        title="Home"
        description="Turn any part of your screen into a live, floating mini-window."
      />

      <Section title="Start a capture">
        <ul className="grid grid-cols-3 gap-3">
          {QUICK_CAPTURES.map(({ kind, title, description }) => {
            const Icon = SOURCE_KIND_ICONS[kind];
            return (
              <li key={kind}>
                <Link
                  to={`/capture?source=${kind}`}
                  className="group flex h-full flex-col rounded-xl border border-border bg-surface-raised p-4 transition-colors hover:border-border-strong hover:bg-surface-hover"
                >
                  <Icon className="mb-3 size-5 text-accent" aria-hidden="true" />
                  <span className="flex items-center gap-1 font-medium">
                    {title}
                    <ArrowRight
                      className="size-3.5 text-muted opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100"
                      aria-hidden="true"
                    />
                  </span>
                  <span className="mt-0.5 text-muted text-xs">{description}</span>
                </Link>
              </li>
            );
          })}
        </ul>
      </Section>

      <Section
        title="Active overlays"
        actions={
          overlays.length > 0 ? (
            <Button asChild variant="ghost" size="sm">
              <Link to="/overlays">Manage</Link>
            </Button>
          ) : null
        }
      >
        {overlays.length === 0 ? (
          <EmptyState
            icon={<Layers />}
            title="No overlays yet"
            description="Start a capture above and it will float over your other windows."
          />
        ) : (
          <>
            <List label="Active overlays">
              {overlays.slice(0, VISIBLE_OVERLAYS).map((overlay) => {
                const kind = sourceKindOf(overlay.config);
                const Icon = SOURCE_KIND_ICONS[kind];
                return (
                  <ListItem
                    key={overlay.id}
                    leading={<Icon className="size-4" aria-hidden="true" />}
                    title={overlay.config.name}
                    description={SOURCE_KIND_LABELS[kind]}
                    actions={<OverlayStateBadge state={overlay.state} />}
                  />
                );
              })}
            </List>
            {overlays.length > VISIBLE_OVERLAYS ? (
              <p className="mt-2 text-muted text-xs">
                And {overlays.length - VISIBLE_OVERLAYS} more.
              </p>
            ) : null}
          </>
        )}
      </Section>

      {hasLayouts ? (
        <Section
          title="Recent layouts"
          actions={
            layouts.length > 0 ? (
              <Button asChild variant="ghost" size="sm">
                <Link to="/layouts">All layouts</Link>
              </Button>
            ) : null
          }
        >
          {layouts.length === 0 ? (
            <EmptyState
              icon={<LayoutGrid />}
              title="No saved layouts"
              description="Save a set of overlays as a layout to bring it back in one click."
            />
          ) : (
            <List label="Recent layouts">
              {byLastUse(layouts)
                .slice(0, RECENT_LAYOUTS)
                .map((layout) => (
                  <ListItem
                    key={layout.id}
                    leading={<LayoutGrid className="size-4" aria-hidden="true" />}
                    title={layout.name}
                    description={`${overlayCountText(layout.overlayCount)} · Saved ${formatDate(layout.updatedAt)}`}
                    actions={
                      <Button
                        size="sm"
                        aria-label={`Restore ${layout.name}`}
                        disabled={layout.overlayCount === 0}
                        onClick={() => restore(layout)}
                      >
                        Restore
                      </Button>
                    }
                  />
                ))}
            </List>
          )}
        </Section>
      ) : null}
      {dialog}
    </>
  );
}
