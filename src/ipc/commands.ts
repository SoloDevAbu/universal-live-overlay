/**
 * Typed wrappers around every Tauri command. Components call these and never
 * `invoke` directly, so a command's name, arguments and result type are
 * declared in exactly one place. The types come from Rust (see ./bindings).
 *
 * Live video frames never pass through here: they stay in the native
 * capture and rendering pipeline.
 */
import { invoke } from "@tauri-apps/api/core";
import type { AppInfo } from "./bindings/AppInfo";
import type { CommandError } from "./bindings/CommandError";

export type { AppInfo, CommandError };

/** Narrows an unknown rejection to the error shape every command returns. */
export function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as CommandError).code === "string" &&
    typeof (value as CommandError).message === "string"
  );
}

export function getAppInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("app_info");
}
