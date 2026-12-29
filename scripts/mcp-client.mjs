// A minimal MCP client for tests: it starts the app's helper the way an AI
// agent does and talks to it on standard input and output.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

/** Starts `program` with `args` and `env` and introduces itself. */
export async function connectAgent({ command, args, env }) {
  const helper = spawn(command, args, {
    env: { ...process.env, ...env },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const waiting = new Map();
  let nextId = 1;
  let ended;
  const end = (reason) => {
    ended ??= new Error(reason);
    for (const { reject } of waiting.values()) reject(ended);
    waiting.clear();
  };
  helper.on("error", (error) => end(`The helper could not be started: ${error.message}`));
  helper.on("exit", (code) => end(`The helper ended with code ${code}.`));
  helper.stdin.on("error", () => {});
  createInterface({ input: helper.stdout }).on("line", (line) => {
    // Anything on standard output that is not a message breaks real agents too.
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      end(`The helper wrote something that is not a message: ${line}`);
      return;
    }
    const call = waiting.get(message.id);
    if (!call) return;
    waiting.delete(message.id);
    if (message.error) call.reject(new Error(message.error.message));
    else call.resolve(message.result);
  });

  const send = (message) =>
    helper.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
  const request = (method, params) =>
    new Promise((resolve, reject) => {
      if (ended) {
        reject(ended);
        return;
      }
      const id = nextId++;
      waiting.set(id, { resolve, reject });
      send({ id, method, params });
    });

  await request("initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "end-to-end test", version: "1" },
  });
  send({ method: "notifications/initialized" });

  return {
    request,
    /** Calls a tool. Resolves with whether it worked and the text of its answer. */
    async callTool(name, args = {}) {
      const result = await request("tools/call", { name, arguments: args });
      const text = result.content.map((part) => part.text ?? "").join("\n");
      return { ok: result.isError !== true, text };
    },
    /** Ends the connection as an agent that quits does, and waits for the helper to end. */
    close() {
      return new Promise((resolve) => {
        if (helper.exitCode !== null || helper.signalCode !== null) {
          resolve(helper.exitCode);
          return;
        }
        helper.once("exit", resolve);
        helper.stdin.end();
      });
    },
  };
}
