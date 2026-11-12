// Settings -> Secrets, stores: add a 1Password store, add a secret that
// reads from it, mix it with a Keychain secret in one role, check that
// opening Settings never reads 1Password, unlock a locked store from the
// Stores tab and from the task popover, and remove a store that secrets
// still use.
//
// The e2e build swaps `op` for an in-memory fake (broker/onepassword.rs
// `fake`), driven with the e2e-only `e2e_onepassword_set` command. It offers
// two accounts, E2EACME (acme.1password.com) and E2EWORK, and reads
// `op://<vault>/<item>/<field>` as `op-value-<item>`, except items named
// `missing` and `denied`. Nothing here touches a real 1Password.

import {
  archiveTask, clickPresent, clickWhenVisible, requireTermicApi, setInputValue, snap, waitForAppShell, waitForText, waitGone, waitVisible,
} from "../helpers";

const settingsLoad = () => browser.execute(() => window.__termic!.invoke("settings_load")) as Promise<any>;

async function waitSaved(pred: (s: any) => boolean, msg: string) {
  await browser.waitUntil(async () => pred(await settingsLoad()), { timeout: 10_000, timeoutMsg: msg });
}

const fakeOp = (state: "ready" | "locked" | "not_installed") =>
  browser.execute(async (s) => { await window.__termic!.invoke("e2e_onepassword_set", { state: s }); }, state);

/** How many `op read`s the fake has served since the app started. */
const opReads = () => browser.execute(async () => (await window.__termic!.invoke("e2e_onepassword_reads")) as number);

/** Set a <select> the way React sees it. */
const setSelect = (sel: string, value: string) =>
  browser.execute((s, v) => {
    const el = document.querySelector(s) as HTMLSelectElement | null;
    if (!el) throw new Error("no select: " + s);
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(el, v);
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }, sel, value);

const attr = (sel: string, name: string) =>
  browser.execute((s, n) => document.querySelector(s)?.getAttribute(n) ?? null, sel, name);

/** Wait for `sel`'s attribute `name` to read `want`. */
const waitAttr = (sel: string, name: string, want: string) =>
  browser.waitUntil(async () => (await attr(sel, name)) === want,
    { timeout: 10_000, timeoutMsg: `${sel} never had ${name}=${want}` });

/** Click the one button labelled `label` in the open dialog whose text has `title`. */
async function confirmDialog(title: string, label: string) {
  await browser.waitUntil(() => browser.execute((t: string) =>
    [...document.querySelectorAll('[role="dialog"]')].some(d => d.textContent?.includes(t)), title),
  { timeout: 10_000, timeoutMsg: `the "${title}" confirm never opened` });
  await browser.execute((t: string, l: string) => {
    const d = [...document.querySelectorAll('[role="dialog"]')].find(x => x.textContent?.includes(t))!;
    ([...d.querySelectorAll("button")].find(b => b.textContent?.trim() === l) as HTMLElement).click();
  }, title, label);
}

const tab = (id: string) => clickPresent(`[data-secrets-tab="${id}"]`);

/** Remount Settings -> Secrets: the page edits a copy seeded on mount. */
async function reopen() {
  await browser.execute(() => window.__termic!.useApp.getState().openSettings("agents"));
  await waitGone('[data-testid="secrets-section"]');
  await browser.execute(() => window.__termic!.useApp.getState().openSettings("secrets"));
  await waitVisible('[data-testid="secrets-section"]');
}

describe("settings: secret stores", () => {
  let original: any;
  let storeId = "";
  let taskId: string | null = null;

  before(async () => {
    await waitForAppShell();
    await requireTermicApi();
    original = await settingsLoad();
    await fakeOp("ready");
    await browser.execute(async (s) => {
      await window.__termic!.invoke("settings_save", { s: { ...s, secrets: [], roles: [], stores: [] } });
    }, original);
    await browser.execute(() => window.__termic!.useApp.getState().openSettings("secrets"));
    await waitVisible('[data-testid="secrets-section"]');
  });

  after(async () => {
    await fakeOp("ready");
    if (taskId) await archiveTask(taskId);
    await browser.execute(async (s) => {
      const t = window.__termic!;
      t.useUI.getState().closeNewTask();
      await t.invoke("settings_save", { s });
      t.useApp.getState().openSettings();
      t.useApp.getState().closeSettings();
    }, original);
  });

  it("lists the Keychain as the one store, always", async () => {
    await tab("stores");
    await waitVisible('[data-testid="stores-table"] [data-store-row="keychain"]');
    expect(await browser.execute(() =>
      [...document.querySelectorAll("[data-store-row]")].map(e => e.getAttribute("data-store-row")))).toEqual(["keychain"]);
    await waitAttr('[data-store-row="keychain"] [data-store-status]', "data-store-status", "ready");
    expect(await browser.execute(() => !!document.querySelector('[data-store-row="keychain"] [data-testid="store-remove"]'))).toBe(false);
    expect(await browser.execute(() => document.querySelector('[data-store-row="keychain"] [data-store-badge]')?.textContent)).toBe("KC");
    await snap("stores-1-keychain-only.png");
  });

  it("says when the 1Password CLI is not installed", async () => {
    await fakeOp("not_installed");
    await clickPresent('[data-testid="stores-add"]');
    await waitVisible('[data-testid="add-store-not-installed"]');
    expect(await attr('[data-testid="add-store-submit"]', "disabled")).not.toBeNull();
    // the cage box lists what the block covers, from the provider table
    expect(await browser.execute(() => document.querySelectorAll('[data-testid="add-store-blocks"] li').length)).toBe(2);
    await snap("stores-2-not-installed.png");
    await fakeOp("ready");
    await browser.execute(() => {
      ([...document.querySelectorAll('[data-testid="add-store-not-installed"] button')].find(b => b.textContent === "Check again") as HTMLElement).click();
    });
    await waitVisible('[data-testid="add-store-account"]');
    await browser.keys("Escape");
    await waitGone('[data-testid="add-store-dialog"]');
  });

  it("adds a 1Password store and tests it", async () => {
    await clickPresent('[data-testid="stores-add"]');
    await waitVisible('[data-testid="add-store-account"]');
    // the first free account, named from its sign-in address
    expect(await browser.execute(() => (document.querySelector('[data-testid="add-store-name"]') as HTMLInputElement).value)).toBe("1Password · acme");
    expect(await attr('[data-testid="add-store-providers"] [data-provider="onepassword"]', "aria-selected")).toBe("true");
    await snap("stores-3-add-store.png");
    await clickPresent('[data-testid="add-store-submit"]');
    await waitAttr('[data-testid="add-store-result"]', "data-result", "ready");
    await waitSaved(s => s.stores?.length === 1, "the store was never saved");
    const s = (await settingsLoad()).stores[0];
    storeId = s.id;
    expect(s).toEqual({ id: "onepassword-1", name: "1Password · acme", provider: "onepassword", account: "E2EACME" });
    await clickPresent('[data-testid="add-store-done"]');
    await waitGone('[data-testid="add-store-dialog"]');
    await waitVisible(`[data-store-row="${storeId}"]`);
    expect(await browser.execute((id) => document.querySelector(`[data-store-row="${id}"] [data-store-badge]`)?.textContent, storeId)).toBe("1P");
    // the same account cannot be added twice
    await clickPresent('[data-testid="stores-add"]');
    await waitVisible('[data-testid="add-store-account"]');
    await setSelect('[data-testid="add-store-account"]', "E2EACME");
    await waitVisible('[data-testid="add-store-taken"]');
    await browser.keys("Escape");
    await waitGone('[data-testid="add-store-dialog"]');
    await snap("stores-4-store-added.png");
  });

  it("refuses a taken store name, the Keychain's included", async () => {
    await clickPresent('[data-testid="stores-add"]');
    await waitVisible('[data-testid="add-store-account"]');
    // the first free account now is the second one
    expect(await browser.execute(() => (document.querySelector('[data-testid="add-store-account"]') as HTMLSelectElement).value)).toBe("E2EWORK");
    for (const taken of ["1Password · acme", "Keychain"]) {
      await setInputValue('[data-testid="add-store-name"]', taken);
      await waitVisible('[data-testid="add-store-name-taken"]');
      expect(await attr('[data-testid="add-store-submit"]', "disabled")).not.toBeNull();
    }
    await setInputValue('[data-testid="add-store-name"]', "Work");
    await waitGone('[data-testid="add-store-name-taken"]');
    await browser.keys("Escape");
    await waitGone('[data-testid="add-store-dialog"]');
  });

  it("offers Retry and Remove when a new store's test does not pass", async () => {
    await clickPresent('[data-testid="stores-add"]');
    await waitVisible('[data-testid="add-store-account"]');
    await setInputValue('[data-testid="add-store-name"]', "Work");
    // the CLI goes away between the account list and the test
    await fakeOp("not_installed");
    await clickPresent('[data-testid="add-store-submit"]');
    await waitAttr('[data-testid="add-store-result"]', "data-result", "not_installed");
    await waitSaved(s => s.stores?.length === 2, "the store was not saved before its test");
    await snap("stores-4b-add-store-not-ready.png");
    // Retry asks again and still reports what it gets
    await clickPresent('[data-testid="add-store-retry"]');
    await waitAttr('[data-testid="add-store-result"]', "data-result", "not_installed");
    // Remove takes the store back and closes the dialog
    await clickPresent('[data-testid="add-store-remove"]');
    await waitGone('[data-testid="add-store-dialog"]');
    await waitSaved(s => s.stores?.length === 1, "Remove never took the store back");
    await waitGone('[data-store-row="onepassword-2"]');
    await fakeOp("ready");
  });

  it("adds a store from Add secret without losing the draft", async () => {
    await tab("secrets");
    await clickPresent('[data-testid="secrets-add"]');
    await waitVisible('[data-testid="add-secret-dialog"]');
    await setSelect('[data-testid="add-secret-preset"]', "anthropic");
    await setInputValue('[data-testid="add-secret-name"]', "draft-keep");
    await clickPresent('[data-testid="add-secret-source-store"]');
    await clickPresent('[data-testid="add-secret-store-add"]');
    await waitVisible('[data-testid="add-store-account"]');
    // the Add store dialog sits on top: Add secret is still there under it
    expect(await browser.execute(() => !!document.querySelector('[data-testid="add-secret-dialog"]'))).toBe(true);
    await setInputValue('[data-testid="add-store-name"]', "Work");
    await clickPresent('[data-testid="add-store-submit"]');
    await waitAttr('[data-testid="add-store-result"]', "data-result", "ready");
    await clickPresent('[data-testid="add-store-done"]');
    await waitGone('[data-testid="add-store-dialog"]');
    // the draft survived, and the new store is the one picked
    expect(await browser.execute(() => (document.querySelector('[data-testid="add-secret-name"]') as HTMLInputElement).value)).toBe("draft-keep");
    expect(await browser.execute(() => (document.querySelector('[data-testid="add-secret-preset"]') as HTMLSelectElement).value)).toBe("anthropic");
    await waitAttr('[data-testid="add-secret-store"] [data-store-option="onepassword-2"]', "aria-selected", "true");
    await snap("stores-4c-store-from-add-secret.png");
    await browser.keys("Escape");
    await waitGone('[data-testid="add-secret-dialog"]');
    await waitSaved(s => s.stores?.length === 2 && !s.secrets?.length, "the store was not saved, or the draft was");
  });

  it("removes a store no secret reads from", async () => {
    await tab("stores");
    await clickPresent('[data-store-row="onepassword-2"] [data-testid="store-remove"]');
    await waitForText("No secret reads from it. Nothing in the store itself changes.");
    await confirmDialog("Remove Work?", "Remove store");
    await waitSaved(s => s.stores?.length === 1, "the unused store was never removed");
    await waitGone('[data-store-row="onepassword-2"]');
  });

  it("adds an API key secret from the store, refusing a bad reference", async () => {
    await tab("secrets");
    await clickPresent('[data-testid="secrets-add"]');
    await waitVisible('[data-testid="add-secret-dialog"]');
    await setSelect('[data-testid="add-secret-preset"]', "openai");
    await clickPresent('[data-testid="add-secret-source-store"]');
    await clickPresent(`[data-testid="add-secret-store"] [data-store-option="${storeId}"]`);
    await waitVisible('[data-testid="add-secret-reference"]');
    // a pasted value's field is not this source's
    expect(await browser.execute(() => !!document.querySelector('[data-testid="add-secret-value"]'))).toBe(false);
    // Touch ID means nobody-at-the-Mac tasks cannot read it: the panel says so
    await waitVisible('[data-testid="add-secret-attended"]');
    await setInputValue('[data-testid="add-secret-reference"]', "op://e2e/openai");
    await waitVisible('[data-testid="add-secret-error-reference"]');
    expect(await attr('[data-testid="add-secret-test"]', "disabled")).not.toBeNull();
    // Test access before saving: a missing item, then the real one
    await setInputValue('[data-testid="add-secret-reference"]', "op://e2e/missing/credential");
    await waitGone('[data-testid="add-secret-error-reference"]');
    await clickPresent('[data-testid="add-secret-test"]');
    await waitAttr('[data-testid="add-secret-test-result"]', "data-status", "missing");
    await setInputValue('[data-testid="add-secret-reference"]', "op://e2e/openai/credential");
    await clickPresent('[data-testid="add-secret-test"]');
    await waitAttr('[data-testid="add-secret-test-result"]', "data-status", "readable");
    await snap("stores-5-add-secret-from-store.png");
    const reads = await opReads();
    await clickPresent('[data-testid="add-secret-submit"]');
    await waitGone('[data-testid="add-secret-dialog"]');
    await waitSaved(s => s.secrets?.some((x: any) => x.kind === "onepassword"), "the store secret was never saved");
    const sec = (await settingsLoad()).secrets.find((x: any) => x.kind === "onepassword");
    expect(sec).toMatchObject({ name: "openai", store: storeId, reference: "op://e2e/openai/credential", recipe: "api_key", service: "", account: "" });
    // saving is not a read: the row shows its store's health, no Touch ID.
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "untested");
    expect(await opReads()).toBe(reads);
    expect(await browser.execute(() => (document.querySelector('[data-secret-row="openai"] [data-col="stored"]') as HTMLElement).innerText))
      .toContain("e2e/openai/credential");
  });

  it("changes a store secret's reference from its row", async () => {
    await clickPresent('[data-secret-row="openai"]');
    await waitVisible('[data-testid="secret-expanded"]');
    // a reference, never a value to replace
    expect(await browser.execute(() => !!document.querySelector('[data-testid="secret-replace"]'))).toBe(false);
    await clickPresent('[data-testid="secret-change-ref"]');
    await waitVisible('[data-testid="change-ref-dialog"]');
    await setInputValue('[data-testid="change-ref-value"]', "op://e2e/denied/credential");
    await clickPresent('[data-testid="change-ref-submit"]');
    await waitGone('[data-testid="change-ref-dialog"]');
    await waitSaved(s => s.secrets.find((x: any) => x.name === "openai")?.reference === "op://e2e/denied/credential", "the reference never changed");
    // the old result is dropped and nothing is read until Test access
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "untested");
    await clickPresent('[data-testid="secret-expanded"] [data-testid="secret-test"]');
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "denied");
    // a dismissal is remembered, so the store reads locked until someone asks
    await reopen();
    await tab("stores");
    await waitAttr(`[data-store-row="${storeId}"] [data-store-status]`, "data-store-status", "locked");
    await tab("secrets");
    await clickPresent('[data-secret-row="openai"]');
    await clickPresent('[data-testid="secret-change-ref"]');
    await setInputValue('[data-testid="change-ref-value"]', "op://e2e/openai/credential");
    await clickPresent('[data-testid="change-ref-submit"]');
    await waitGone('[data-testid="change-ref-dialog"]');
    // Test access is the user asking: it reads, and its yes clears the memory
    await clickPresent('[data-testid="secret-expanded"] [data-testid="secret-test"]');
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "readable");
  });

  it("mixes a Keychain secret and a store secret in one role, and filters by store", async () => {
    await browser.execute(async () => {
      const t = window.__termic!;
      const s = await t.invoke("settings_load") as any;
      const op = s.secrets.find((x: any) => x.kind === "onepassword");
      const gh = { id: "gh-e2e", name: "gh-e2e", kind: "generic", service: "gh:github.com", account: "alice", recipe: "github", hosts: ["api.github.com", "github.com"] };
      await t.invoke("settings_save", { s: { ...s, secrets: [...s.secrets, gh], roles: [
        { id: "mixed", name: "Mixed", colour: "teal", description: "", secrets: ["gh-e2e", op.id], rule_sets: [] },
      ] } });
    });
    await waitSaved(s => s.roles?.[0]?.secrets?.length === 2, "the mixed role was refused");
    await reopen();
    await waitVisible('[data-testid="secrets-store-filter"]');
    await setSelect('[data-testid="secrets-store-filter"]', storeId);
    await browser.waitUntil(() => browser.execute(() =>
      [...document.querySelectorAll("[data-secret-row]")].map(e => e.getAttribute("data-secret-row")).join(",") === "openai"),
    { timeout: 5_000, timeoutMsg: "the store filter did not narrow the table" });
    await setSelect('[data-testid="secrets-store-filter"]', "keychain");
    await browser.waitUntil(() => browser.execute(() =>
      [...document.querySelectorAll("[data-secret-row]")].map(e => e.getAttribute("data-secret-row")).join(",") === "gh-e2e"),
    { timeout: 5_000, timeoutMsg: "the Keychain filter did not narrow the table" });
    await setSelect('[data-testid="secrets-store-filter"]', "");
    // the role screen says the 1Password store needs someone at the Mac
    await tab("roles");
    await clickPresent('[data-role-row="Mixed"]');
    await waitVisible('[data-testid="role-attended-store"]');
    await snap("stores-6-mixed-role.png");
  });

  it("never reads 1Password when Settings opens, showing the store's health instead", async () => {
    const before = await opReads();
    await reopen();
    // nobody tested it in this mount: the row says so rather than reading
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "untested");
    // Keychain rows are still probed on open
    await browser.waitUntil(async () => (await attr('[data-secret-row="gh-e2e"] [data-status]', "data-status")) !== "checking",
      { timeout: 10_000, timeoutMsg: "the Keychain row was never probed" });
    expect(await opReads()).toBe(before);
    // a locked store shows on the row, still without a read
    await fakeOp("locked");
    await reopen();
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "locked");
    expect(await opReads()).toBe(before);
    // the health card names the store, not the Keychain
    await browser.waitUntil(() => browser.execute(() =>
      (document.querySelector('[data-testid="secrets-health"]') as HTMLElement).innerText.includes("openai: unlock 1Password · acme.")),
    { timeout: 10_000, timeoutMsg: "the health card never named the locked store" });
    // Test access is what reads it
    await fakeOp("ready");
    await clickPresent('[data-secret-row="openai"]');
    await clickPresent('[data-testid="secret-expanded"] [data-testid="secret-test"]');
    await waitAttr('[data-secret-row="openai"] [data-status]', "data-status", "readable");
    expect(await opReads()).toBe(before + 1);
  });

  it("unlocks a locked store from the Stores tab", async () => {
    await fakeOp("locked");
    await reopen();
    await tab("stores");
    const row = `[data-store-row="${storeId}"]`;
    await waitAttr(`${row} [data-store-status]`, "data-store-status", "locked");
    await snap("stores-6b-stores-tab-locked.png");
    await clickPresent(`${row} [data-testid="store-action"]`);
    await waitAttr(`${row} [data-store-status]`, "data-store-status", "ready");
    expect(await browser.execute((r) => !!document.querySelector(`${r} [data-testid="store-action"]`), row)).toBe(false);
  });

  (process.platform !== "darwin" ? it.skip : it)("reads the role's store secrets at spawn, then shows a locked store in the task popover, and Unlock clears it", async () => {
    await fakeOp("ready");
    const before = await opReads();
    // a task on the mixed role: Enforce FS with the block, so the role applies
    taskId = await browser.execute(async () => {
      const t = window.__termic!;
      t.useApp.getState().closeSettings();
      const proj = t.useApp.getState().projects.find((p: any) => p.name === "fixture-repo");
      const task = await t.ipc.taskOpenRepo(proj.id, "fakeagent", "e2e-stores-locked");
      await t.ipc.taskSetSandbox(task.id, "enforce-fs", [], [], true, true);
      await t.ipc.taskSetRole(task.id, "mixed");
      await t.useApp.getState().loadAll();
      t.useApp.getState().setActiveTask(task.id);
      return task.id as string;
    });
    const chip = `[data-task-id="${taskId}"] [data-testid="cage-chip"]`;
    await waitVisible(`${chip}[data-role="mixed"]`);
    // the broker reads the role's 1Password secret once at spawn, so the
    // first request does not wait on Touch ID
    await browser.waitUntil(async () => (await opReads()) > before,
      { timeout: 15_000, timeoutMsg: "the broker never prefetched the store secret" });
    // the store locks; the popover asks again when it opens
    await fakeOp("locked");
    await clickWhenVisible(chip);
    await waitVisible(`[data-testid="secrets-stores-need-you"] [data-store-id="${storeId}"][data-status="locked"]`);
    await waitVisible(`${chip} [data-testid="secrets-chip-stores"]`);
    // the Keychain's own state is per secret, never a "needs you" row
    expect(await browser.execute(() => document.querySelectorAll('[data-testid="secrets-store-row"]').length)).toBe(1);
    await snap("stores-7-popover-locked.png");
    await clickWhenVisible('[data-testid="secrets-store-unlock"]');
    await waitGone('[data-testid="secrets-stores-need-you"]');
    await waitGone(`${chip} [data-testid="secrets-chip-stores"]`);
    await browser.keys("Escape");
    await waitGone('[data-testid="cage-settings"]');
  });

  it("removes a store with the secrets that read from it", async () => {
    await reopen();
    await tab("stores");
    await waitVisible(`[data-store-row="${storeId}"]`);
    await clickPresent(`[data-store-row="${storeId}"] [data-testid="store-remove"]`);
    await waitForText("1 secret reads from it and goes too: openai.");
    await confirmDialog("Remove 1Password · acme?", "Remove store and 1 secret");
    await waitSaved(s => !(s.stores ?? []).some((x: any) => x.id === storeId), "the store was never removed");
    const s = await settingsLoad();
    expect(s.secrets.map((x: any) => x.name)).toEqual(["gh-e2e"]);
    expect(s.roles[0].secrets).toEqual(["gh-e2e"]);
    await waitGone(`[data-store-row="${storeId}"]`);
  });
});
