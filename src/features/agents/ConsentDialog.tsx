import { Bot } from "lucide-react";
import { AlertDialog } from "radix-ui";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui";
import type { ConsentRequest } from "@/ipc/bindings/ConsentRequest";
import { useAgentsStore } from "@/stores/agents";
import { questionTitle, REASON_TEXT } from "./texts";

/**
 * Nobody reads a question in less time. A click or key that was meant for
 * what was there a moment ago must not agree to anything.
 */
export const ALLOW_AFTER_MS = 1200;

/** The question an agent waits with, over whatever the window shows. */
export function ConsentDialog() {
  const question = useAgentsStore((store) => store.status?.question);
  // Each question starts from the beginning, also right after another one.
  return question ? <Question key={question.id} question={question} /> : null;
}

function Question({ question }: { question: ConsentRequest }) {
  const answer = useAgentsStore((store) => store.answer);
  const [mayAllow, setMayAllow] = useState(false);
  const [secondsLeft, setSecondsLeft] = useState(question.timeoutSeconds);

  useEffect(() => {
    const allowTimer = setTimeout(() => setMayAllow(true), ALLOW_AFTER_MS);
    const until = performance.now() + question.timeoutSeconds * 1000;
    const countdown = setInterval(() => {
      setSecondsLeft(Math.max(0, Math.ceil((until - performance.now()) / 1000)));
    }, 1000);
    return () => {
      clearTimeout(allowTimer);
      clearInterval(countdown);
    };
  }, [question.timeoutSeconds]);

  return (
    <AlertDialog.Root
      open
      onOpenChange={(open) => {
        // Escape.
        if (!open) void answer(question.id, false);
      }}
    >
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="fixed inset-0 z-60 animate-fade-in bg-scrim" />
        {/* Focus starts on the first button that is a Cancel: the answer that changes nothing. */}
        <AlertDialog.Content className="-translate-x-1/2 -translate-y-1/2 fixed top-1/2 left-1/2 z-60 max-h-[calc(100vh-2rem)] w-[min(28rem,calc(100vw-2rem))] animate-pop-in overflow-y-auto rounded-xl border border-border bg-surface p-5 shadow-popover">
          <AlertDialog.Title className="flex items-start gap-2.5 font-semibold text-base">
            <Bot className="mt-0.5 size-5 shrink-0 text-accent" aria-hidden="true" />
            <span className="min-w-0 break-words">{questionTitle(question)}</span>
          </AlertDialog.Title>
          <AlertDialog.Description asChild>
            <div className="mt-3 text-sm">
              {question.subject || question.appName ? (
                <dl className="mb-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 rounded-lg bg-surface-sunken px-3 py-2">
                  {question.subject ? (
                    <>
                      <dt className="text-muted">Name</dt>
                      <dd className="min-w-0 break-words">{question.subject}</dd>
                    </>
                  ) : null}
                  {question.newName ? (
                    <>
                      <dt className="text-muted">New name</dt>
                      <dd className="min-w-0 break-words">{question.newName}</dd>
                    </>
                  ) : null}
                  {question.appName ? (
                    <>
                      <dt className="text-muted">Shows</dt>
                      <dd className="min-w-0 break-words">{question.appName}</dd>
                    </>
                  ) : null}
                </dl>
              ) : null}
              <p className="font-medium">If you allow this:</p>
              <ul className="mt-1 list-disc space-y-1 pl-5">
                {question.reasons.map((reason) => (
                  <li key={reason}>{REASON_TEXT[reason]}</li>
                ))}
              </ul>
            </div>
          </AlertDialog.Description>
          <div className="mt-5 flex items-center justify-end gap-2">
            {/* Not announced every second: the sentence is there to be read when needed. */}
            <p className="mr-auto text-muted text-xs">
              No answer in {secondsLeft} s counts as a no.
            </p>
            <AlertDialog.Cancel asChild>
              <Button>Don't allow</Button>
            </AlertDialog.Cancel>
            <Button
              variant="primary"
              disabled={!mayAllow}
              onClick={() => void answer(question.id, true)}
            >
              Allow
            </Button>
          </div>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  );
}
