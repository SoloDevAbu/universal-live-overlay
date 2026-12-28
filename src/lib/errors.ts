import type { ErrorCode } from "@/ipc/bindings/ErrorCode";
import { isCommandError } from "@/ipc/commands";

/** What to tell the user for each kind of failure. Never contains a window title. */
const TEXT: Record<ErrorCode, string | undefined> = {
  permissionDenied: "The app is not allowed to capture the screen yet.",
  inputPermissionDenied: "The app is not allowed to pass clicks on to other apps yet.",
  sourceUnavailable: "That window or display is no longer there.",
  sourceRefused: "The system does not allow this window or display to be captured.",
  unsupported: "Screen capture is not available on this system.",
  notFound: "That overlay no longer exists.",
  layoutNotFound: "That layout no longer exists.",
  layoutNameTaken: "Another layout already has this name.",
  storage: "The change could not be saved to disk.",
  // The native side words these itself (which value was wrong, who holds a
  // shortcut, what is part of Pro, or a general failure).
  shortcutTaken: undefined,
  shortcutUnavailable: undefined,
  invalidInput: undefined,
  needsPro: undefined,
  licenseInvalid: undefined,
  updatesOff: undefined,
  internal: undefined,
};

/** A sentence for the user about a failed command. */
export function describeError(
  error: unknown,
  fallback = "Something went wrong. Try again.",
): string {
  if (!isCommandError(error)) return fallback;
  return TEXT[error.code] ?? (error.message || fallback);
}

export function errorCode(error: unknown): ErrorCode | undefined {
  return isCommandError(error) ? error.code : undefined;
}
