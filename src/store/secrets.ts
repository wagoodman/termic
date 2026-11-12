// Secrets + roles as the task-side surfaces read them (sidebar key, title bar
// key, footer chip, dialogs). Settings owns the records; this is a read-only
// mirror refreshed when Settings closes, plus a per-task "something
// suspicious happened" flag the footer's existing 2s poll feeds.
//
// Kept out of the app store on purpose: a write here (rare) must not wake the
// ~233-key app state's subscribers, and the app store's writes (constant)
// must not re-run these selectors more than the one `find` each costs.

import { create } from "zustand";
import * as ipc from "@/lib/ipc";
import { resolveRole, type Role, type SecretDef, type StoreDef, type StoreStatus, type Task } from "@/lib/types";
import { configuredRole } from "@/lib/secretsUi";
import { useApp } from "./app";

const EMPTY_ROLES: Role[] = [];
const EMPTY_SECRETS: SecretDef[] = [];
const EMPTY_STORES: StoreDef[] = [];
let statusInFlight: Promise<void> | null = null;
// a refresh asked for mid-flight runs once more after it, so a caller that
// just changed something never gets the pre-change answer.
let statusAgain = false;
// bumped by every unlock: a refresh that started before one cannot overwrite
// the unlock's (newer) answer.
let statusGen = 0;

interface SecretsState {
  roles: Role[];
  secrets: SecretDef[];
  stores: StoreDef[];
  /** Last known health per store id (`stores_status`). Refreshed on demand
   *  (Settings open, a store save, a task chip mount or its popover opening);
   *  an unlock records its own answer. Empty until the first refresh. */
  storeStatus: Record<string, StoreStatus>;
  refreshStoreStatus: () => Promise<void>;
  /** Run a store's unlock and record what it reports. */
  unlockStore: (id: string) => Promise<StoreStatus>;
  /** Task ids whose broker reported a Suspicious event. Only ever holds
   *  `true`; absent = none seen. */
  suspicious: Record<string, true>;
  load: () => Promise<void>;
  /** Take lists a save just wrote, so task-side surfaces see an edit
   *  without waiting for Settings to close. Bails when nothing changed. */
  put: (next: { roles?: Role[]; secrets?: SecretDef[]; stores?: StoreDef[] }) => void;
  /** Bails on an unchanged value: it is called from a poll. */
  setSuspicious: (taskId: string, on: boolean) => void;
}

export const useSecrets = create<SecretsState>((set, get) => ({
  roles: EMPTY_ROLES,
  secrets: EMPTY_SECRETS,
  stores: EMPTY_STORES,
  storeStatus: {},
  refreshStoreStatus: () => {
    // one ask at a time: every mounted task chip may ask on mount, and each
    // ask runs the provider's CLI.
    if (statusInFlight) { statusAgain = true; return statusInFlight; }
    const run = (): Promise<void> => {
      const gen = statusGen;
      return ipc.storesStatus().catch(() => null).then(st => {
        // dropped for an unlock that landed meanwhile: ask again, or every
        // other store would sit on "Checking" until some later refresh.
        if (st && gen !== statusGen) statusAgain = true;
        else if (st && JSON.stringify(st) !== JSON.stringify(get().storeStatus)) set({ storeStatus: st });
        if (statusAgain) { statusAgain = false; return run(); }
        statusInFlight = null;
      });
    };
    statusInFlight = run();
    return statusInFlight;
  },
  unlockStore: async (id) => {
    statusGen++;
    const st = await ipc.storeUnlock(id).catch(e => ({ status: "error", detail: String(e) }) as StoreStatus);
    statusGen++;
    const cur = get().storeStatus;
    if (JSON.stringify(cur[id]) !== JSON.stringify(st)) set({ storeStatus: { ...cur, [id]: st } });
    return st;
  },
  suspicious: {},
  load: async () => {
    const s = await ipc.settingsLoad().catch(() => null);
    if (!s) return;
    const roles = s.roles?.length ? s.roles : EMPTY_ROLES;
    const secrets = s.secrets?.length ? s.secrets : EMPTY_SECRETS;
    get().put({ roles, secrets, stores: s.stores ?? EMPTY_STORES });
  },
  put: (next) => {
    // keep identity when nothing changed, so every row's key does not
    // re-render on each Settings close.
    const cur = get();
    const roles = next.roles ? (next.roles.length ? next.roles : EMPTY_ROLES) : cur.roles;
    const secrets = next.secrets ? (next.secrets.length ? next.secrets : EMPTY_SECRETS) : cur.secrets;
    const stores = next.stores ? (next.stores.length ? next.stores : EMPTY_STORES) : cur.stores;
    const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
    if (same(cur.roles, roles) && same(cur.secrets, secrets) && same(cur.stores, stores)) return;
    set({ roles, secrets, stores });
  },
  setSuspicious: (taskId, on) => {
    const cur = get().suspicious;
    if (!!cur[taskId] === on) return;
    const next = { ...cur };
    if (on) next[taskId] = true; else delete next[taskId];
    set({ suspicious: next });
  },
}));

let started = false;
/** Load once, then reload whenever the Settings overlay closes (that is where
 *  roles are edited). Idempotent; called from the hooks below. */
export function ensureSecretsSync(): void {
  if (started) return;
  started = true;
  void useSecrets.getState().load();
  let wasOpen = !!useApp.getState().view.settingsOpen;
  useApp.subscribe(s => {
    const open = !!s.view.settingsOpen;
    if (wasOpen && !open) void useSecrets.getState().load();
    wasOpen = open;
  });
}

type RoleTask = Pick<Task, "id" | "role" | "sandbox_mode" | "sandbox_enabled" | "sandbox_block_keychain" | "docker_sandbox_enabled">;

/** The role a task runs with (`role`), and the one it would run with if its
 *  Keychain were blocked (`configured`, for the uncaged notice). Reads the
 *  task's own pick only, so it subscribes to nothing in the app store
 *  (performance.md bear trap 8). */
export function useTaskRole(task: RoleTask | null | undefined): { role: Role | null; configured: Role | null } {
  ensureSecretsSync();
  const roles = useSecrets(s => s.roles);
  if (!task || roles.length === 0) return { role: null, configured: null };
  return { role: resolveRole(task, roles), configured: configuredRole(task, roles) };
}
