// Secret stores as the UI sees them: one table row per provider, plus the
// helpers every screen shares. A third provider is a row here, a module in
// src-tauri/src/broker/, and its strings; no screen counts providers.
//
// No React, no IPC: stores.test.ts pins these.

import type { ItemKind, Provider, Role, SecretDef, StoreDef, StoreStatus } from "@/lib/types";
import { i18n } from "@/lib/i18n";

/** Every kind a store can be: the built-in Keychain plus any saved provider,
 *  "unknown" (a newer Termic's) included. */
export type StoreKind = "keychain" | Provider;
/** The providers this build can talk to. */
export type KnownProvider = Exclude<Provider, "unknown">;

/** The id the always-present Keychain store goes by (secrets.rs `KEYCHAIN_STORE`). */
export const KEYCHAIN_STORE = "keychain";

export interface ProviderInfo {
  /** The `SecretDef.kind` a secret reading from this provider is saved as.
   *  Spelled out, never derived from the provider's name. */
  itemKind: ItemKind;
  /** Product name. Shown as a store's provider, never inside fixed copy. */
  label: string;
  /** Neutral two-letter badge, set here and never derived from a name. */
  badge: string;
  caps: {
    /** Termic can write values into it ("Paste a token"). */
    write: boolean;
    /** Reads work with nobody at the Mac. */
    unattended: boolean;
  };
  /** `manage.stores.blocks.*` keys: what "Block credential stores" denies
   *  for this provider (sandbox.rs). */
  blocks: string[];
  /** The action button per status, as a `manage.stores.action.*` key. None
   *  where the provider has nothing to offer. */
  action: Partial<Record<StoreStatus["status"], "unlock" | "signIn">>;
  /** Where to get the provider's CLI, for "not installed". */
  installUrl?: string;
}

/** Indexed by a `StoreKind`, an "unknown" store gets undefined: guard it. */
export const PROVIDERS: Record<"keychain" | KnownProvider, ProviderInfo> & Partial<Record<StoreKind, ProviderInfo>> = {
  keychain: {
    itemKind: "generic", label: "Keychain", badge: "KC",
    caps: { write: true, unattended: true },
    blocks: ["keychainServices", "keychainFiles"],
    action: {},
  },
  onepassword: {
    itemKind: "onepassword", label: "1Password", badge: "1P",
    caps: { write: false, unattended: false },
    blocks: ["onepasswordApp", "onepasswordConfig"],
    action: { locked: "unlock", signed_out: "signIn" },
    installUrl: "https://developer.1password.com/docs/cli/get-started/",
  },
};

/** The providers a store can be added for (everything but the built-in). */
export const ADDABLE: KnownProvider[] = (Object.keys(PROVIDERS) as StoreKind[]).filter((k): k is KnownProvider => k !== "keychain" && k !== "unknown");

/** A store as screens list it. The Keychain is synthesised, never saved. */
export interface UiStore { id: string; name: string; kind: StoreKind; account: string }

/** The built-in Keychain store. Its name is translated, so it is built at
 *  each call (render time) rather than once at import. */
export const keychainStore = (): UiStore =>
  ({ id: KEYCHAIN_STORE, name: i18n.t("secrets:manage.stores.keychainName"), kind: "keychain", account: "" });

/** The Keychain first, then the configured stores. */
export function allStores(stores: StoreDef[] | undefined): UiStore[] {
  return [keychainStore(), ...(stores ?? []).map(s => ({ id: s.id, name: s.name, kind: s.provider, account: s.account }))];
}

export const isKeychainKind = (k: SecretDef["kind"]) => k === "generic" || k === "internet" || k === "protected";

/** The store a secret reads through. A store that is gone reads as one with
 *  the saved id and no provider row, so the UI can say so. */
export function storeOf(s: Pick<SecretDef, "kind" | "store">, stores: StoreDef[] | undefined): UiStore | null {
  if (isKeychainKind(s.kind)) return keychainStore();
  return allStores(stores).find(x => x.id === s.store) ?? null;
}

/** Secrets that read through store `id`. */
export function storeUsers(id: string, secrets: SecretDef[]): SecretDef[] {
  return id === KEYCHAIN_STORE ? secrets.filter(s => isKeychainKind(s.kind)) : secrets.filter(s => !isKeychainKind(s.kind) && s.store === id);
}

/** `op://vault/item/field` or `op://vault/item/section/field`. Mirrors
 *  secrets.rs `op_ref_ok` (Rust `char::is_control`: C0, DEL and C1). */
export function opRefOk(r: string): boolean {
  if (!r.startsWith("op://")) return false;
  const parts = r.slice(5).split("/");
  // eslint-disable-next-line no-control-regex
  return parts.length >= 3 && parts.length <= 4 && parts.every(p => p.trim() !== "" && !p.includes("?") && !/[\u0000-\u001f\u007f-\u009f]/.test(p));
}

/** A reference shortened for a table cell: `Dev/OpenAI/credential`. */
export const shortRef = (r: string) => r.replace(/^op:\/\//, "");

/** Whether a store's status asks something of the user. */
export const needsYou = (st: StoreStatus | undefined) => !!st && st.status !== "ready";

/** The stores a role reads through whose status is not ready, Keychain
 *  excluded (its locks show per secret). Each store once, in role order. */
export function storesNeedingYou(role: Role | null, secrets: SecretDef[], stores: StoreDef[] | undefined, status: Record<string, StoreStatus>): UiStore[] {
  if (!role) return [];
  const out: UiStore[] = [];
  for (const id of role.secrets) {
    const s = secrets.find(x => x.id === id);
    const st = s && storeOf(s, stores);
    if (!st || st.kind === "keychain" || out.some(o => o.id === st.id)) continue;
    if (needsYou(status[st.id])) out.push(st);
  }
  return out;
}

/** Names of the stores a role reads through that need someone at the Mac to
 *  approve a read, each once. A scheduled task on such a role sees those
 *  reads fail (warn, let it run: docs/sandbox.md "Credential stores"). */
export function attendedStores(role: Role, secrets: SecretDef[], stores: StoreDef[] | undefined): string[] {
  const out: string[] = [];
  for (const id of role.secrets) {
    const s = secrets.find(x => x.id === id);
    const st = s && storeOf(s, stores);
    if (st && PROVIDERS[st.kind]?.caps.unattended === false && !out.includes(st.name)) out.push(st.name);
  }
  return out;
}

/** "1Password · acme" from an account's sign-in address. Never from the
 *  email: a store's name reaches the agent in the broker's 503, so a
 *  personal `my.1password.com` account is just "1Password". */
export function defaultStoreName(provider: KnownProvider, a: { url: string; email?: string }): string {
  const host = a.url.replace(/^https?:\/\//, "").split(".")[0] ?? "";
  const short = host && host !== "my" ? host : "";
  return short ? `${PROVIDERS[provider].label} · ${short}` : PROVIDERS[provider].label;
}

/** A store id that passes secrets.rs `id_ok` and is not taken. */
export function newStoreId(provider: KnownProvider, taken: StoreDef[]): string {
  let n = 1;
  while (taken.some(s => s.id === `${provider}-${n}`)) n++;
  return `${provider}-${n}`;
}
