/**
 * AI agents that work with the app: who has a key, what they did and the
 * question one of them waits with. The native side decides everything; it
 * also takes a question that nobody answers as a no. This only shows it.
 */
import { create } from "zustand";
import {
  type AddedAgent,
  type AgentsStatus,
  addAgent,
  answerAgent,
  getAgentsStatus,
  isCommandError,
  removeAgent,
  resumeAgents,
} from "@/ipc/commands";
import { onIpcEvent } from "@/ipc/events";
import { describeError } from "@/lib/errors";
import { showToast } from "./toasts";

/** The native side refuses longer names. */
export const AGENT_NAME_MAX_LENGTH = 40;

interface AgentsStore {
  /** `undefined` until the native side has answered once. */
  status: AgentsStatus | undefined;
  /** The native side did not answer. */
  unreadable: boolean;
  /** Asks for the status and follows later changes. Returns a function that stops following. */
  follow: () => () => void;
  reload: () => Promise<void>;
  /** Rejects with the reason when the name is not accepted. */
  add: (name: string) => Promise<AddedAgent>;
  /** Resolves with whether the agent is gone; the user has been told when it is not. */
  remove: (id: number) => Promise<boolean>;
  resume: () => Promise<void>;
  /** Answers the question with this id. */
  answer: (id: number, allow: boolean) => Promise<void>;
}

export const useAgentsStore = create<AgentsStore>()((set, get) => {
  // Counts what has arrived. An answer to a question asked before something
  // newer arrived is out of date.
  let heard = 0;
  function show(status: AgentsStatus) {
    heard += 1;
    set({ status, unreadable: false });
  }

  async function reload() {
    const before = heard;
    try {
      const status = await getAgentsStatus();
      if (before === heard) show(status);
    } catch {
      if (before === heard) set({ unreadable: true });
    }
  }

  return {
    status: undefined,
    unreadable: false,
    follow: () => {
      const stopListening = onIpcEvent("agents:changed", show);
      void reload();
      return stopListening;
    },
    reload,
    // The status after a change arrives as an event too, and may be newer
    // than the one in the answer. Asking again gets it right in any order.
    add: async (name) => {
      const added = await addAgent(name);
      await reload();
      return added;
    },
    remove: async (id) => {
      try {
        await removeAgent(id);
        await reload();
        return true;
      } catch (error) {
        showToast({
          tone: "error",
          title: "The agent could not be removed",
          description: describeError(error),
        });
        return false;
      }
    },
    resume: async () => {
      try {
        await resumeAgents();
        await reload();
      } catch (error) {
        showToast({
          tone: "error",
          title: "The agents could not go on",
          description: describeError(error),
        });
      }
    },
    answer: async (id, allow) => {
      const { status } = get();
      // Gone from the screen at once. What comes next arrives as an event.
      if (status?.question?.id === id) set({ status: { ...status, question: null } });
      try {
        await answerAgent(id, allow);
      } catch (error) {
        // A no that comes too late changes nothing: no answer is one as well.
        if (allow) {
          showToast({
            tone: "error",
            title: "This was not allowed",
            description: isCommandError(error)
              ? error.message
              : "Your answer did not get through. The agent can ask again.",
          });
        }
      }
    },
  };
});
