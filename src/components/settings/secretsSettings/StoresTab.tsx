// Stores tab: where secret values are read from. The Keychain is always
// listed first and cannot be removed; every other store is one account of a
// provider (stores.ts). Health comes from `stores_status`, which never
// prompts; the action button (Unlock / Sign in) does.

import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Plus } from "lucide-react";
import { onepasswordAccounts } from "@/lib/ipc";
import type { StoreDef } from "@/lib/types";
import { useSecrets } from "@/store/secrets";
import { useUI } from "@/store/ui";
import { Button } from "@/components/ui/Button";
import { Eyebrow, InfoTip } from "./parts";
import { PROVIDERS, allStores, storeUsers, type UiStore } from "@/lib/stores";
import { toggleSecret } from "./model";
import { StoreBadge, StoreStatusChip } from "./storeParts";
import { AddStoreDialog } from "./AddStoreDialog";
import type { SecretsModel } from "./SecretsSection";

// ponytail: module-level, lives until reload; account emails rarely change.
let lastWho: Record<string, string> = {};

export function StoresTab({ model }: { model: SecretsModel }) {
  const { t } = useTranslation("secrets");
  const { secrets, roles, stores } = model;
  const status = useSecrets(s => s.storeStatus);
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  // who each 1Password account is signed in as, for the Account column.
  // Names only, and asked only when a 1Password store exists. Seeded from
  // the last answer so the column does not flip uuid -> email on every open.
  const [who, setWho] = useState<Record<string, string>>(lastWho);
  const hasOp = stores.some(s => s.provider === "onepassword");
  useEffect(() => {
    if (!hasOp) return;
    onepasswordAccounts()
      .then(list => { lastWho = Object.fromEntries(list.map(a => [a.id, a.email || a.url])); setWho(lastWho); })
      .catch(() => {});
  }, [hasOp]);

  const list = allStores(stores);

  async function unlock(id: string) {
    setBusy(id);
    await useSecrets.getState().unlockStore(id);
    setBusy(null);
  }

  async function remove(st: UiStore) {
    const users = storeUsers(st.id, secrets);
    const ok = await useUI.getState().askConfirm({
      title: t("manage.stores.remove.title", { store: st.name }),
      message: users.length === 0
        ? t("manage.stores.remove.unused")
        : t(users.length === 1 ? "manage.stores.remove.used_one" : "manage.stores.remove.used_other",
          { count: users.length, names: users.map(s => s.name).join(", ") }),
      confirmLabel: users.length === 0 ? t("manage.stores.remove.confirm") : t(users.length === 1 ? "manage.stores.remove.confirmWith_one" : "manage.stores.remove.confirmWith_other", { count: users.length }),
      destructive: true,
    });
    if (!ok) return;
    // the secrets go with it, and so do their places in roles: validation
    // refuses a secret whose store is gone.
    const gone = new Set(users.map(s => s.id));
    await model.save({
      stores: stores.filter(s => s.id !== st.id),
      secrets: secrets.filter(s => !gone.has(s.id)),
      roles: roles.map(r => [...gone].reduce((acc, id) => toggleSecret(acc, id, false), r)),
    });
  }

  return (
    <div className="flex flex-col gap-4" data-testid="stores-tab">
      <div className="flex items-center justify-between">
        <Eyebrow className="flex items-center gap-1.5">
          {t("manage.stores.heading", { count: list.length })}
          <InfoTip text={t("manage.stores.headingTip")} />
        </Eyebrow>
        <Button variant="primary" data-testid="stores-add" onClick={() => setAdding(true)}>
          <Plus className="h-4 w-4" /> {t("manage.stores.add")}
        </Button>
      </div>
      <div className="overflow-hidden rounded-lg border border-[var(--color-border)]">
        <table className="w-full table-fixed text-left text-[13px]" data-testid="stores-table">
          <thead className="bg-[var(--color-bg-1)] text-[11.5px] uppercase tracking-wider text-[var(--color-fg-faint)]">
            <tr>
              <th className="w-[24%] px-3 py-2.5 font-medium">{t("manage.stores.colStore")}</th>
              <th className="w-[20%] px-3 py-2.5 font-medium">{t("manage.stores.colAccount")}</th>
              <th className="w-[20%] px-3 py-2.5 font-medium">{t("manage.stores.colCaps")}</th>
              <th className="w-[10%] px-3 py-2.5 font-medium">{t("manage.stores.colSecrets")}</th>
              <th className="w-[13%] px-3 py-2.5 font-medium">{t("manage.stores.colStatus")}</th>
              <th className="w-[13%] px-3 py-2.5" />
            </tr>
          </thead>
          <tbody>
            {list.map(st => {
              const p = PROVIDERS[st.kind];
              const st8 = status[st.id];
              const action = st8 && p?.action[st8.status];
              const n = storeUsers(st.id, secrets).length;
              return (
                <tr key={st.id} data-store-row={st.id} className="border-t border-[var(--color-border-soft)] align-top">
                  <td className="px-3 py-3">
                    <span className="flex items-center gap-2">
                      <StoreBadge kind={st.kind} />
                      <span className="min-w-0 wrap-anywhere font-medium">{st.name}</span>
                    </span>
                  </td>
                  <td className="px-3 py-3 text-[var(--color-fg-dim)] [overflow-wrap:anywhere]">
                    {st.kind === "keychain" ? t("manage.stores.thisMac") : who[st.account] ?? st.account}
                  </td>
                  <td className="px-3 py-3">
                    <div className="flex flex-wrap gap-1">
                      {p && <Cap on={p.caps.write} label={p.caps.write ? t("manage.stores.cap.write") : t("manage.stores.cap.readOnly")} />}
                      {p && <Cap on={p.caps.unattended} label={p.caps.unattended ? t("manage.stores.cap.unattended") : t("manage.stores.cap.attended")} />}
                    </div>
                  </td>
                  <td className="px-3 py-3" data-col="secrets">{n}</td>
                  <td className="px-3 py-3"><StoreStatusChip status={st8} /></td>
                  <td className="px-3 py-3">
                    <div className="flex flex-col items-end gap-1">
                      {action && (
                        <Button size="sm" data-testid="store-action" disabled={busy === st.id} onClick={() => void unlock(st.id)}>
                          {t(`manage.stores.action.${action}`)}
                        </Button>
                      )}
                      {st.kind !== "keychain" && (
                        <Button size="sm" variant="danger" data-testid="store-remove" onClick={() => void remove(st)}>
                          {t("manage.stores.remove.button")}
                        </Button>
                      )}
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {adding && (
        <AddStoreDialog
          existing={stores}
          onClose={() => setAdding(false)}
          onAdd={(s: StoreDef) => model.save({ stores: [...stores, s] })}
          onRemove={id => model.save({ stores: stores.filter(s => s.id !== id) })}
        />
      )}
    </div>
  );
}

/** A capability chip. Muted when it is a limitation. */
function Cap({ on, label }: { on: boolean; label: string }) {
  return (
    <span data-cap={String(on)} className={on
      ? "rounded-full border border-[var(--color-border)] bg-[var(--color-bg-2)] px-2 py-px text-[11.5px]"
      : "rounded-full border border-dashed border-[var(--color-border)] px-2 py-px text-[11.5px] text-[var(--color-fg-dim)]"}>
      {label}
    </span>
  );
}
