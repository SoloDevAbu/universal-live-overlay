import type { AddedAgent } from "@/ipc/commands";

/** What an agent calls the app. */
const SERVER = "universal-live-overlay";

/** The variable the helper reads the key from, `ulo_core::agent::KEY_VARIABLE`. */
const KEY_VARIABLE = "ULO_AGENT_KEY";

/** The argument that makes the app's program the helper, `ulo_core::agent::HELPER_ARGUMENT`. */
const HELPER_ARGUMENT = "mcp";

/**
 * The path as one word for every shell of the system. A path on Windows
 * cannot hold a double quote, so those do for all shells there, but for the
 * rare name with a "$" or "`", which PowerShell takes for its own even then.
 */
function quoted(path: string): string {
  if (/^[A-Za-z]:\\|^\\\\/.test(path)) {
    return /[$`]/.test(path) ? `'${path.replaceAll("'", "''")}'` : `"${path}"`;
  }
  return `'${path.replaceAll("'", `'\\''`)}'`;
}

/** Without the usual "--" before the program: PowerShell takes that for itself. */
export function claudeCodeCommand({ key, program }: AddedAgent): string {
  return `claude mcp add --env ${KEY_VARIABLE}=${key} --scope user ${SERVER} ${quoted(program)} ${HELPER_ARGUMENT}`;
}

/** Claude Code refuses a name it already has, with the key of an agent that was removed. */
export const CLAUDE_CODE_REMOVE = `claude mcp remove --scope user ${SERVER}`;

/** The form most other agents take. */
export function jsonConfiguration({ key, program }: AddedAgent): string {
  return JSON.stringify(
    {
      mcpServers: {
        [SERVER]: { command: program, args: [HELPER_ARGUMENT], env: { [KEY_VARIABLE]: key } },
      },
    },
    null,
    2,
  );
}
