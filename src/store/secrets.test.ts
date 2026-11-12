import { beforeEach, describe, expect, it, vi } from "vitest";
import type { StoreStatus } from "@/lib/types";

type Status = Record<string, StoreStatus>;
const ipc = vi.hoisted(() => ({
  storesStatus: vi.fn<() => Promise<Status>>(),
  storeUnlock: vi.fn<(id: string) => Promise<StoreStatus>>(),
}));
vi.mock("@/lib/ipc", () => ipc);

import { useSecrets } from "./secrets";

/** A promise the test resolves by hand. */
function deferred<T>() {
  let resolve!: (v: T) => void;
  const p = new Promise<T>(r => { resolve = r; });
  return { p, resolve };
}

beforeEach(() => {
  ipc.storesStatus.mockReset();
  ipc.storeUnlock.mockReset();
  useSecrets.setState({ storeStatus: {} });
});

describe("store status", () => {
  it("coalesces concurrent refreshes into at most one more ask", async () => {
    const first = deferred<Status>();
    ipc.storesStatus.mockReturnValueOnce(first.p).mockResolvedValue({ a: { status: "locked" } });
    const calls = Array.from({ length: 5 }, () => useSecrets.getState().refreshStoreStatus());
    first.resolve({ a: { status: "ready" } });
    await Promise.all(calls);
    // the first ask, then one re-run for everything asked meanwhile
    expect(ipc.storesStatus).toHaveBeenCalledTimes(2);
    expect(useSecrets.getState().storeStatus).toEqual({ a: { status: "locked" } });
  });

  it("asks once when nobody asks again mid-flight", async () => {
    ipc.storesStatus.mockResolvedValue({ a: { status: "ready" } });
    await useSecrets.getState().refreshStoreStatus();
    expect(ipc.storesStatus).toHaveBeenCalledTimes(1);
  });

  it("never lets a refresh that started before an unlock overwrite it", async () => {
    const stale = deferred<Status>();
    // the stale answer, then the re-ask the dropped answer triggers
    ipc.storesStatus.mockReturnValueOnce(stale.p).mockResolvedValue({ a: { status: "ready" }, b: { status: "locked" } });
    ipc.storeUnlock.mockResolvedValue({ status: "ready" });
    const refresh = useSecrets.getState().refreshStoreStatus();
    await useSecrets.getState().unlockStore("a");
    expect(useSecrets.getState().storeStatus.a).toEqual({ status: "ready" });
    stale.resolve({ a: { status: "locked" }, b: { status: "locked" } });
    await refresh;
    expect(useSecrets.getState().storeStatus.a).toEqual({ status: "ready" });
    // the other stores still get an answer
    expect(useSecrets.getState().storeStatus.b).toEqual({ status: "locked" });
  });

  it("keeps state identity when the answer did not change", async () => {
    ipc.storesStatus.mockResolvedValue({ a: { status: "ready" } });
    await useSecrets.getState().refreshStoreStatus();
    const before = useSecrets.getState().storeStatus;
    await useSecrets.getState().refreshStoreStatus();
    expect(useSecrets.getState().storeStatus).toBe(before);
  });

  it("records an unlock that failed as an error", async () => {
    ipc.storeUnlock.mockRejectedValue("boom");
    expect(await useSecrets.getState().unlockStore("a")).toEqual({ status: "error", detail: "boom" });
    expect(useSecrets.getState().storeStatus.a).toEqual({ status: "error", detail: "boom" });
  });
});
