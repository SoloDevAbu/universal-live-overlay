const TIME_FORMAT = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });
const DATE_FORMAT = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });

/** A date for people, in the system's language, from a Unix time in seconds. Empty for no date. */
export function formatDate(seconds: number): string {
  const date = new Date(seconds * 1000);
  return Number.isNaN(date.getTime()) ? "" : DATE_FORMAT.format(date);
}

/** The time of day, like `formatDate`. */
export function formatTime(seconds: number): string {
  const date = new Date(seconds * 1000);
  return Number.isNaN(date.getTime()) ? "" : TIME_FORMAT.format(date);
}

/** "1 overlay", "3 overlays". */
export function overlayCountText(count: number): string {
  return count === 1 ? "1 overlay" : `${count} overlays`;
}
