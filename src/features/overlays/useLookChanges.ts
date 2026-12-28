import { useEffect, useMemo, useRef } from "react";
import type { OverlayStyle } from "@/ipc/bindings/OverlayStyle";
import type { ViewSpec } from "@/ipc/bindings/ViewSpec";
import type { OverlayInfo, OverlayPatch } from "@/ipc/commands";
import { latestOnly } from "@/lib/latestOnly";
import { useOverlaysStore } from "@/stores/overlays";

/**
 * Changes single values of an overlay's look. The engine takes the style and
 * the view whole, so two changes made quickly one after the other could undo
 * each other: the second would be built on values from before the first. Here
 * one request is under way at a time, changes made meanwhile are collected,
 * and each request starts from what the one before it left.
 */
export function useLookChanges({ id, config }: OverlayInfo) {
  const update = useOverlaysStore((store) => store.update);
  const { style, view } = config;
  /** What the engine has, as far as it is known. */
  const known = useRef({ style, view });
  const sending = useRef(false);

  useEffect(() => {
    // While a request is under way its own answer is the newer one.
    if (!sending.current) known.current = { style, view };
  }, [style, view]);

  return useMemo(() => {
    let waiting: { style?: Partial<OverlayStyle>; view?: Partial<ViewSpec> } = {};

    const send = latestOnly(async () => {
      const { style: styleChange, view: viewChange } = waiting;
      waiting = {};
      const patch: OverlayPatch = {};
      if (styleChange) patch.style = { ...known.current.style, ...styleChange };
      if (viewChange) patch.view = { ...known.current.view, ...viewChange };
      sending.current = true;
      const changed = await update(id, patch);
      sending.current = false;
      if (changed) {
        known.current = {
          style: patch.style ?? known.current.style,
          view: patch.view ?? known.current.view,
        };
      }
    });

    return {
      changeStyle: (change: Partial<OverlayStyle>) => {
        waiting.style = { ...waiting.style, ...change };
        return send(undefined);
      },
      changeView: (change: Partial<ViewSpec>) => {
        waiting.view = { ...waiting.view, ...change };
        return send(undefined);
      },
    };
  }, [id, update]);
}
