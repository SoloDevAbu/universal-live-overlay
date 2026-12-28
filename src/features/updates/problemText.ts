import type { UpdateProblem } from "@/ipc/bindings/UpdateProblem";

/** What went wrong and what to do, for each problem the native side reports. */
export const PROBLEM_TEXT: Record<UpdateProblem, string> = {
  offline: "The update server could not be reached. Check your internet connection and try again.",
  badAnswer: "The update server gave an answer the app does not understand. Try again later.",
  notGenuine:
    "The download could not be confirmed as genuine, so it was thrown away. Nothing was installed. Try again later.",
  installFailed: "The update could not be installed. You still have the version from before.",
};
