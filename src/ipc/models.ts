/**
 * Shapes the screens work with before the native side provides them.
 *
 * Settings and overlays now come from the generated bindings in ./bindings.
 * What is left here is the draft of a saved layout, which Phase 8 replaces.
 */
export interface Layout {
  id: string;
  name: string;
  overlayCount: number;
  /** ISO 8601 time of the last save. */
  updatedAt: string;
}
