import { expect, it, vi } from "vitest";
import { optionalNativeListeners } from "./native-listeners";

it("releases successful and late native listeners when a sibling fails", async () => {
  const stopped = vi.fn();
  const late = vi.fn();
  let finish!: (stop: () => void) => void;
  const release = optionalNativeListeners(
    Promise.resolve(stopped),
    Promise.reject(new Error("bridge unavailable")),
    new Promise((resolve) => {
      finish = resolve;
    }),
    Promise.resolve(() => {
      throw new Error("bridge closed");
    }),
    Promise.resolve(async () => {
      throw new Error("unlisten unavailable");
    }),
  );
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(stopped).not.toHaveBeenCalled();
  release();
  release();
  finish(late);
  await vi.waitFor(() => {
    expect(stopped).toHaveBeenCalledTimes(1);
    expect(late).toHaveBeenCalledTimes(1);
  });
});
