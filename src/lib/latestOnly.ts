/**
 * Wraps a slow sender for a value that changes faster than it can be sent (a
 * dragged slider). One send runs at a time; values that arrive meanwhile
 * replace each other, and the newest is sent next. So the last value sent is
 * always the last value given, which separate requests under way together do
 * not guarantee. The returned promise settles when nothing is left to send.
 */
export function latestOnly<T>(send: (value: T) => Promise<unknown>): (value: T) => Promise<void> {
  let waiting: { value: T } | undefined;
  let sending: Promise<void> | undefined;

  async function sendAll() {
    for (let next = waiting; next; next = waiting) {
      waiting = undefined;
      try {
        await send(next.value);
      } catch {
        // The sender reports its own failures; the next value still goes out.
      }
    }
  }

  return (value) => {
    waiting = { value };
    sending ??= sendAll().finally(() => {
      sending = undefined;
    });
    return sending;
  };
}
