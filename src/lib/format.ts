const DATE_FORMAT = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });

/** A date for people, in the system's language. Empty when the value is not a date. */
export function formatDate(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? "" : DATE_FORMAT.format(date);
}

/** "1 overlay", "3 overlays". */
export function overlayCountText(count: number): string {
  return count === 1 ? "1 overlay" : `${count} overlays`;
}
