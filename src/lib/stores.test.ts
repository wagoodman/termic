import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import en from "@/locales/en";
import type { Role, SecretDef, StoreDef } from "@/lib/types";
import {
  ADDABLE, KEYCHAIN_STORE, PROVIDERS, allStores, attendedStores, defaultStoreName, newStoreId, opRefOk, shortRef, storeOf, storeUsers, storesNeedingYou,
} from "@/lib/stores";
import { secretProblems, storedIn } from "@/components/settings/secretsSettings/model";

const op: StoreDef = { id: "onepassword-1", name: "1Password · acme", provider: "onepassword", account: "AACCT" };
const kc: SecretDef = { id: "gh", name: "gh", kind: "generic", service: "gh:github.com", account: "alice", recipe: "github", hosts: ["api.github.com"] };
const opSecret = (id: string, store = op.id): SecretDef => ({
  id, name: id, kind: "onepassword", service: "", account: "", store, reference: "op://Dev/OpenAI/credential", recipe: "api_key", hosts: [`${id}.example.io`],
});
const role = (secrets: string[]): Role => ({ id: "r", name: "R", colour: "blue", description: "", secrets, rule_sets: [] });

describe("provider table", () => {
  it("lists the Keychain first and never as addable", () => {
    expect(allStores([op]).map(s => s.id)).toEqual([KEYCHAIN_STORE, op.id]);
    expect(allStores(undefined).map(s => s.kind)).toEqual(["keychain"]);
    expect(ADDABLE).not.toContain("keychain");
  });

  it("gives every provider a fixed two-letter badge and real block strings", () => {
    // one set of keys feeds Add store and the task's sandbox picker
    const blocks = (en.secrets.manage as { stores: { blocks: Record<string, string> } }).stores.blocks;
    for (const p of Object.values(PROVIDERS)) {
      expect(p.badge).toMatch(/^[A-Z0-9]{2}$/);
      for (const b of p.blocks) expect(blocks[b], `manage.stores.blocks.${b}`).toBeTruthy();
    }
    // the KC/1P pair, not letters off a name
    expect([PROVIDERS.keychain.badge, PROVIDERS.onepassword.badge]).toEqual(["KC", "1P"]);
  });

  it("leaves a store a newer Termic saved out of the addable list", () => {
    const unknown: StoreDef = { id: "v", name: "Vault", provider: "unknown", account: "x" };
    expect(allStores([unknown])[1].kind).toBe("unknown");
    expect(PROVIDERS[allStores([unknown])[1].kind]).toBeUndefined();
    expect(ADDABLE).not.toContain("unknown");
  });

  it("keeps the Keychain store id in step with secrets.rs", () => {
    const src = readFileSync("src-tauri/src/secrets.rs", "utf8");
    expect(/pub const KEYCHAIN_STORE: &str = "([^"]+)"/.exec(src)?.[1]).toBe(KEYCHAIN_STORE);
  });
});

describe("references", () => {
  it("accepts op:// with 3 or 4 segments, like secrets.rs op_ref_ok", () => {
    expect(opRefOk("op://Dev/OpenAI/credential")).toBe(true);
    expect(opRefOk("op://Dev/OpenAI/api/credential")).toBe(true);
    for (const bad of ["op://Dev/OpenAI", "op://Dev//x", "op://a/b/c/d/e", "op://Dev/OpenAI/x?attribute=otp", "https://Dev/a/b", " op://a/b/c", "op://a/b/c\n", "op://a/b/c\u0085"]) {
      expect(opRefOk(bad), bad).toBe(false);
    }
    expect(shortRef("op://Dev/OpenAI/credential")).toBe("Dev/OpenAI/credential");
  });

  it("validates a store draft on its reference, not Keychain fields", () => {
    const base = { name: "k", service: "", account: "", hosts: ["h.io"] };
    expect(secretProblems({ ...base, kind: "onepassword", reference: "op://a/b/c" }, [])).toEqual({});
    expect(secretProblems({ ...base, kind: "onepassword", reference: "op://a/b" }, []).reference).toBe("reference");
    // a Keychain draft still needs both
    expect(secretProblems(base, []).keychain).toBe("keychain");
  });

  it("says a store secret is stored in its store", () => {
    expect(storedIn(opSecret("k"))).toEqual({ by: "store", store: op.id, reference: "op://Dev/OpenAI/credential" });
    expect(storedIn(kc).by).toBe("gh");
  });
});

describe("which secrets and roles use a store", () => {
  it("resolves each secret's store", () => {
    expect(storeOf(kc, [op])?.id).toBe(KEYCHAIN_STORE);
    expect(storeOf(opSecret("k"), [op])?.id).toBe(op.id);
    expect(storeOf(opSecret("k", "gone"), [op])).toBeNull();
    expect(storeUsers(op.id, [kc, opSecret("a"), opSecret("b", "other")]).map(s => s.id)).toEqual(["a"]);
    expect(storeUsers(KEYCHAIN_STORE, [kc, opSecret("a")]).map(s => s.id)).toEqual(["gh"]);
  });

  it("lists a role's stores that need you, each once, Keychain left out", () => {
    const secrets = [kc, opSecret("a"), opSecret("b")];
    const r = role(["gh", "a", "b"]);
    expect(storesNeedingYou(r, secrets, [op], { [op.id]: { status: "ready" } })).toEqual([]);
    expect(storesNeedingYou(r, secrets, [op], { [op.id]: { status: "locked" }, keychain: { status: "locked" } }).map(s => s.id)).toEqual([op.id]);
    // unknown status (not asked yet) is not "needs you"
    expect(storesNeedingYou(r, secrets, [op], {})).toEqual([]);
    expect(storesNeedingYou(null, secrets, [op], { [op.id]: { status: "locked" } })).toEqual([]);
  });

  it("names the stores a scheduled task could not use", () => {
    const secrets = [kc, opSecret("a"), opSecret("b")];
    expect(attendedStores(role(["gh"]), secrets, [op])).toEqual([]);
    expect(attendedStores(role(["gh", "a", "b"]), secrets, [op])).toEqual(["1Password · acme"]);
  });
});

describe("new stores", () => {
  it("defaults the name from the sign-in address", () => {
    expect(defaultStoreName("onepassword", { url: "acme.1password.com", email: "alice@acme.com" })).toBe("1Password · acme");
    // never the email: the name reaches the agent in the broker's 503
    expect(defaultStoreName("onepassword", { url: "my.1password.com", email: "alice@example.io" })).toBe("1Password");
    expect(defaultStoreName("onepassword", { url: "", email: "" })).toBe("1Password");
  });

  it("mints an unused id that secrets.rs id_ok accepts", () => {
    expect(newStoreId("onepassword", [])).toBe("onepassword-1");
    expect(newStoreId("onepassword", [op])).toBe("onepassword-2");
    expect(newStoreId("onepassword", [op])).toMatch(/^[A-Za-z0-9_-]{1,64}$/);
  });
});
