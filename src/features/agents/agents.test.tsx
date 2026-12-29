import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { FakeBackendOptions } from "@/dev/fakeBackend";
import type { AgentsStatus } from "@/ipc/commands";
import { useAgentsStore } from "@/stores/agents";
import { mockBackend, renderApp } from "@/test/render";
import { ALLOW_AFTER_MS } from "./ConsentDialog";
import { claudeCodeCommand, jsonConfiguration } from "./setup";

const AGENT: AgentsStatus["agents"][number] = {
  id: 7,
  name: "Claude Code",
  createdAt: 1_797_758_200,
  lastSeenAt: null,
  connected: true,
  mayReadTitles: false,
};

/** The app with agents switched on, at `path`, once it knows about them. */
async function start(options: FakeBackendOptions = {}, path = "/agents") {
  const backend = mockBackend({ settings: { agentControl: true }, ...options });
  const view = renderApp(path);
  await waitFor(() => expect(useAgentsStore.getState().status).toBeDefined());
  return { backend, ...view };
}

const question = () => screen.findByRole("alertdialog");
const allow = () => screen.getByRole("button", { name: "Allow" });
/** Until "Allow" can be pressed. */
const wait = () => waitFor(() => expect(allow()).toBeEnabled(), { timeout: ALLOW_AFTER_MS + 1000 });

afterEach(() => {
  vi.useRealTimers();
});

describe("the question an agent waits with", () => {
  it("says who wants what and what it means, and passes on a yes", async () => {
    const { backend, user } = await start({}, "/settings");

    await act(() =>
      backend.askForConsent({ appName: "Browser", reasons: ["clickThrough", "coverScreen"] }),
    );

    const dialog = await question();
    expect(dialog).toHaveAccessibleName("Claude Code wants to change an overlay");
    expect(dialog).toHaveTextContent("Tutorial video");
    expect(dialog).toHaveTextContent("Browser");
    expect(
      within(dialog)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual([
      "Your clicks go through the overlay to whatever is under it.",
      "Overlays cover more than half of a screen.",
    ]);
    await wait();
    await user.click(allow());

    expect(backend.callsOf("agent_consent_answer")).toEqual([{ id: 1, allow: true }]);
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  });

  it("starts on the answer that changes nothing", async () => {
    const { backend, user } = await start();
    await act(() => backend.askForConsent({}));
    await question();

    expect(screen.getByRole("button", { name: "Don't allow" })).toHaveFocus();
    await user.keyboard("{Enter}");

    expect(backend.callsOf("agent_consent_answer")).toEqual([{ id: 1, allow: false }]);
  });

  it("takes Escape as a no, and a click next to it as nothing", async () => {
    const { backend, user } = await start();
    await act(() => backend.askForConsent({}));
    await question();

    fireEvent.pointerDown(document.body);
    fireEvent.click(document.body);
    expect(backend.callsOf("agent_consent_answer")).toEqual([]);
    await user.keyboard("{Escape}");

    expect(backend.callsOf("agent_consent_answer")).toEqual([{ id: 1, allow: false }]);
  });

  it("cannot be allowed by a click that was already on its way", async () => {
    const { backend, user } = await start();
    await act(() => backend.askForConsent({}));
    await question();

    fireEvent.click(allow());
    expect(allow()).toBeDisabled();
    await wait();

    // The next question starts from the beginning.
    await act(() => backend.askForConsent({ deed: "deleteLayout", reasons: ["deleteLayout"] }));
    expect(await question()).toHaveAccessibleName("Claude Code wants to delete a layout");
    expect(allow()).toBeDisabled();
    expect(backend.callsOf("agent_consent_answer")).toEqual([]);
    await user.keyboard("{Escape}");
    expect(backend.callsOf("agent_consent_answer")).toEqual([{ id: 2, allow: false }]);
  });

  it("goes away by itself when the native side closes it", async () => {
    const { backend } = await start();
    await act(() => backend.askForConsent({}));
    await question();

    await act(() => backend.setAgents({ question: null }));

    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(backend.callsOf("agent_consent_answer")).toEqual([]);
  });

  it("tells the user when a yes came too late, and not when a no did", async () => {
    const { backend, user } = await start();
    const late = { code: "invalidInput", message: "This question is no longer open." } as const;
    backend.failNext("agent_consent_answer", late);
    await act(() => backend.askForConsent({}));
    await question();
    await user.click(screen.getByRole("button", { name: "Don't allow" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(screen.queryByText("This was not allowed")).toBeNull();

    backend.failNext("agent_consent_answer", late);
    await act(() => backend.askForConsent({}));
    await question();
    await wait();
    await user.click(allow());
    expect(await screen.findByText("This was not allowed")).toBeInTheDocument();
  });

  it("is shown over another dialog and over the introduction", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "Add an agent" }));
    await act(() => backend.askForConsent({}));
    await question();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    // Only the question is gone.
    expect(screen.getByRole("dialog")).toHaveAccessibleName("Add an agent");
  });

  it("is there when the window opens after it was asked", async () => {
    await start({
      agents: {
        access: "on",
        question: {
          id: 3,
          agent: "Claude Code",
          deed: "readTitles",
          subject: null,
          newName: null,
          appName: null,
          reasons: ["readTitles"],
          timeoutSeconds: 50,
        },
      },
    });
    expect(await question()).toHaveAccessibleName("Claude Code wants to read window titles");
  });

  it("shows the name an overlay would get", async () => {
    const { backend } = await start();
    await act(() =>
      backend.askForConsent({
        subject: "Server monitor",
        newName: "Safe to close",
        reasons: ["rename"],
      }),
    );
    const dialog = await question();
    expect(within(dialog).getByText("Server monitor")).toBeInTheDocument();
    expect(within(dialog).getByText("New name").nextSibling).toHaveTextContent("Safe to close");
  });

  it("leaves Control and a digit alone", async () => {
    const { backend, user } = await start();
    await act(() => backend.askForConsent({}));
    await question();
    await user.keyboard("{Control>}1{/Control}");
    expect(
      screen.getByRole("heading", { level: 1, name: "AI agents", hidden: true }),
    ).toBeInTheDocument();
  });
});

describe("the AI agents screen", () => {
  it("is off until the user switches it on", async () => {
    const { backend, user } = await start({ settings: {} });
    const control = screen.getByRole("switch", { name: "Let AI agents control the app" });
    expect(control).not.toBeChecked();

    await user.click(control);

    await waitFor(() =>
      expect(backend.callsOf("settings_update")).toEqual([{ patch: { agentControl: true } }]),
    );
    expect(backend.agents().access).toBe("on");
  });

  it("is part of Pro", async () => {
    await start({ tier: "free" });
    expect(await screen.findByText("AI agents are part of Pro")).toBeInTheDocument();
    expect(screen.queryByRole("switch")).toBeNull();
  });

  it("adds an agent and shows its key once, ready to paste", async () => {
    const { backend, user } = await start();
    const written: string[] = [];
    vi.spyOn(navigator.clipboard, "writeText").mockImplementation(async (text) => {
      written.push(text);
    });
    await user.click(screen.getByRole("button", { name: "Add an agent" }));
    await user.type(screen.getByRole("textbox", { name: "Name" }), " Claude Code {Enter}");

    const dialog = await screen.findByRole("dialog", { name: "Connect Claude Code" });
    expect(backend.callsOf("agent_add")).toEqual([{ name: "Claude Code" }]);
    expect(within(dialog).getByRole("button", { name: "Copy" })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(written[0]).toMatch(
      /^claude mcp add --env ULO_AGENT_KEY=ulo_1_\w+ --scope user universal-live-overlay "C:\\Program Files\\.*\.exe" mcp$/,
    );
    const again = "claude mcp remove --scope user universal-live-overlay";
    expect(within(dialog).getByText(again)).toBeInTheDocument();
    await user.click(within(dialog).getByRole("radio", { name: "Other agents" }));
    expect(within(dialog).queryByText(again)).toBeNull();
    await user.click(within(dialog).getByRole("button", { name: "Copy" }));
    expect(JSON.parse(written[1] ?? "")).toMatchObject({
      mcpServers: { "universal-live-overlay": { args: ["mcp"] } },
    });
    await user.click(within(dialog).getByRole("button", { name: "Done" }));

    const list = await screen.findByRole("list", { name: "Your agents" });
    expect(list).toHaveTextContent("Claude Code");
    expect(document.body).not.toHaveTextContent("ulo_1_");
  });

  it("keeps the name and says why it was not taken", async () => {
    const { user } = await start({ agents: { access: "on", agents: [AGENT] } });
    await user.click(screen.getByRole("button", { name: "Add an agent" }));
    await user.click(screen.getByRole("button", { name: "Add" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name.");
    await user.type(screen.getByRole("textbox", { name: "Name" }), "claude code{Enter}");
    expect(await screen.findByText("Another agent already has this name.")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("claude code");
  });

  it("removes an agent after asking", async () => {
    const { backend, user } = await start({ agents: { access: "on", agents: [AGENT] } });
    expect(await screen.findByText("Connected")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Remove Claude Code" }));
    expect(backend.callsOf("agent_remove")).toEqual([]);
    await user.click(screen.getByRole("button", { name: "Remove" }));

    expect(backend.callsOf("agent_remove")).toEqual([{ id: 7 }]);
    expect(await screen.findByText("No agents yet")).toBeInTheDocument();
  });

  it("says that emergency recovery stopped the agents, and lets them go on", async () => {
    const { backend, user } = await start({ agents: { access: "on", paused: true } });
    expect(await screen.findByRole("alert")).toHaveTextContent("All agents are paused.");
    await user.click(screen.getByRole("button", { name: "Let them go on" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(backend.agents().paused).toBe(false);
  });

  it("says when agents cannot connect", async () => {
    await start({ agents: { access: "failed" } });
    expect(await screen.findByRole("alert")).toHaveTextContent("Agents cannot connect right now.");
  });

  it("offers another try when nothing could be read", async () => {
    const backend = mockBackend({ settings: { agentControl: true } });
    backend.failNext("agents_status", { code: "storage", message: "no" });
    const { user } = renderApp("/agents");
    expect(await screen.findByText("Your agents could not be read")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("No agents yet")).toBeInTheDocument();
  });

  it("lists what agents did, as it happens", async () => {
    const { backend } = await start({ agents: { access: "on", agents: [AGENT] } });
    expect(screen.getByText("Nothing so far.")).toBeInTheDocument();
    const entry = { at: 1_797_758_200, agent: "Claude Code" };
    await act(() =>
      backend.setAgents({
        activity: [
          { ...entry, id: 2, deed: "deleteLayout", subject: "Coding", outcome: "refused" },
          { ...entry, id: 1, deed: "hideAll", subject: null, outcome: "done" },
        ],
      }),
    );
    const rows = within(await screen.findByRole("list", { name: "What agents did" }));
    const [first, second] = rows.getAllByRole("listitem");
    expect(first).toHaveTextContent('Delete layout "Coding"');
    expect(first).toHaveTextContent("Not allowed");
    expect(second).toHaveTextContent("Hide all overlays");
    expect(second).toHaveTextContent("Done");
  });
});

describe("the steps to connect an agent", () => {
  const status = {} as AgentsStatus;

  it("quote the path for the shells of each system", () => {
    const command = (program: string) =>
      claudeCodeCommand({ status, id: 1, key: "ulo_1_k", program }).split("overlay ")[1];
    expect(command("C:\\Users\\O'Neil & co\\app.exe")).toBe(
      '"C:\\Users\\O\'Neil & co\\app.exe" mcp',
    );
    expect(command("C:\\Users\\j$mith's\\app.exe")).toBe("'C:\\Users\\j$mith''s\\app.exe' mcp");
    expect(command("/Applications/It's $HOME.app/x")).toBe(
      "'/Applications/It'\\''s $HOME.app/x' mcp",
    );
  });

  it("are valid JSON for any path", () => {
    const program = 'C:\\a "b"\\x.exe';
    const parsed = JSON.parse(jsonConfiguration({ status, id: 1, key: "ulo_1_k", program }));
    expect(parsed.mcpServers["universal-live-overlay"]).toEqual({
      command: program,
      args: ["mcp"],
      env: { ULO_AGENT_KEY: "ulo_1_k" },
    });
  });
});
