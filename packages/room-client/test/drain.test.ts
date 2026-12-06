import { expect, test, vi } from "vitest";
import { drainer, RETRY_MIN_MS, type Step } from "@uplink-room/protocol/drain";

test("stopping during a retry never starts another step when the delay resolves", async () => {
  const entered = Promise.withResolvers<number>();
  const delay = Promise.withResolvers<void>();
  const step = vi.fn<() => Promise<Step>>().mockResolvedValueOnce("retry").mockResolvedValue("done");
  const drain = drainer(step, (ms) => {
    entered.resolve(ms);
    return delay.promise;
  });
  drain.kick();
  expect(await entered.promise).toBe(RETRY_MIN_MS);
  drain.stop();
  drain.kick();
  delay.resolve();
  await new Promise<void>((resolve) => setImmediate(resolve));
  expect(step).toHaveBeenCalledTimes(1);
});

test("an active drainer retries after the pause and continues while more work is returned", async () => {
  const entered = Promise.withResolvers<number>();
  const delay = Promise.withResolvers<void>();
  const completed = Promise.withResolvers<void>();
  const step = vi.fn<() => Promise<Step>>()
    .mockResolvedValueOnce("retry")
    .mockResolvedValueOnce("more")
    .mockImplementationOnce(async () => {
      completed.resolve();
      return "done";
    });
  const drain = drainer(step, (ms) => {
    entered.resolve(ms);
    return delay.promise;
  });
  drain.kick();
  expect(await entered.promise).toBe(RETRY_MIN_MS);
  expect(step).toHaveBeenCalledTimes(1);
  delay.resolve();
  await completed.promise;
  expect(step).toHaveBeenCalledTimes(3);
  drain.stop();
});
