// Add store: pick a provider (a list, even with one entry), then that
// provider's form. 1Password: an account the app offers its CLI, a name,
// and "Sign in and test", which saves the store and raises the app's
// approval prompt once. A store is reference-only: Termic never writes to it.

import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ShieldOff } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { onepasswordAccounts } from "@/lib/ipc";
import type { OnepasswordAccount, StoreDef, StoreStatus } from "@/lib/types";
import { useSecrets } from "@/store/secrets";
import { Button } from "@/components/ui/Button";
import { AppDialog } from "@/components/ui/Dialog";
import { Input } from "@/components/ui/Input";
import { cn } from "@/lib/utils";
import { Eyebrow } from "./parts";
import { ADDABLE, PROVIDERS, allStores, defaultStoreName, newStoreId, type KnownProvider } from "@/lib/stores";
import { StoreBadge, StoreStatusChip } from "./storeParts";

/** The account list, or why there is none. */
type Accounts = { state: "loading" } | { state: "ok"; list: OnepasswordAccount[] } | { state: "not_installed" } | { state: "error"; detail: string };

const labelCls = "text-[13px] font-medium";
const field = "h-9 rounded-lg border border-[var(--color-border)] bg-[var(--color-bg)] px-3 text-[13px] text-[var(--color-fg)] outline-none focus:border-[var(--color-accent)]";

export function AddStoreDialog({ existing, onClose, onAdd, onRemove }: {
  existing: StoreDef[]; onClose: () => void; onAdd: (s: StoreDef) => Promise<boolean>;
  /** Take back a store this dialog saved whose test did not pass. */
  onRemove: (id: string) => Promise<boolean>;
}) {
  const { t } = useTranslation("secrets");
  const [provider, setProvider] = useState<KnownProvider>(ADDABLE[0]);
  const [q, setQ] = useState("");
  const [accounts, setAccounts] = useState<Accounts>({ state: "loading" });
  const [account, setAccount] = useState("");
  const [name, setName] = useState("");
  // a ref, not state: the mount `load` closes over the first render, and a
  // slow account list must not overwrite a name typed meanwhile.
  const nameTouched = useRef(false);
  const [busy, setBusy] = useState(false);
  // set once the store is saved: the dialog then reports the test.
  const [result, setResult] = useState<StoreStatus | null>(null);
  const [savedId, setSavedId] = useState("");

  // ponytail: the account loader is 1Password's whatever provider is
  // picked; give ProviderInfo an `accounts` loader when a second one lands.
  const load = () => {
    setAccounts({ state: "loading" });
    onepasswordAccounts()
      .then(list => {
        setAccounts({ state: "ok", list });
        const free = list.find(a => !existing.some(s => s.provider === provider && s.account === a.id));
        if (free) pick(free);
      })
      .catch((e: StoreStatus | string) => setAccounts(
        typeof e !== "object" ? { state: "error", detail: String(e) }
          : e.status === "not_installed" ? { state: "not_installed" }
          : { state: "error", detail: e.status === "error" ? e.detail : t(`manage.stores.status.${e.status}`) }));
  };
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(load, []);

  function pick(a: OnepasswordAccount) {
    setAccount(a.id);
    if (!nameTouched.current) setName(defaultStoreName(provider, a));
  }

  const taken = existing.some(s => s.provider === provider && s.account === account);
  // the built-in Keychain counts, under its translated name and its own: a
  // store named "Keychain" would read as it.
  const nameTaken = [...allStores(existing).map(s => s.name), PROVIDERS.keychain.label].includes(name.trim());
  const ok = accounts.state === "ok" && !!account && !!name.trim() && !taken && !nameTaken;

  async function submit() {
    if (!ok || busy) return;
    setBusy(true);
    const s: StoreDef = { id: newStoreId(provider, existing), name: name.trim(), provider, account };
    if (await onAdd(s)) {
      setSavedId(s.id);
      setResult(await useSecrets.getState().unlockStore(s.id));
    }
    setBusy(false);
  }

  async function removeSaved() {
    setBusy(true);
    if (await onRemove(savedId)) onClose();
    setBusy(false);
  }

  async function retry() {
    setBusy(true);
    setResult(await useSecrets.getState().unlockStore(savedId));
    setBusy(false);
  }

  const shown = ADDABLE.filter(p => !q.trim() || PROVIDERS[p].label.toLowerCase().includes(q.trim().toLowerCase()));
  const p = PROVIDERS[provider];

  return (
    <AppDialog open onOpenChange={v => { if (!v) onClose(); }} title={t("manage.stores.addTitle")} description={t("manage.stores.addBody")} className="max-w-2xl">
      <div className="flex flex-col gap-4" data-testid="add-store-dialog">
        {result ? (
          <div className="flex flex-col gap-3" data-testid="add-store-result" data-result={result.status}>
            <div className="flex items-center gap-2 text-[13px]">
              <StoreBadge kind={provider} /><span className="font-medium">{name.trim()}</span><StoreStatusChip status={result} />
            </div>
            <div className="text-[12.5px] text-[var(--color-fg-dim)]">
              {result.status === "ready" ? t("manage.stores.testReady") : result.status === "error" ? result.detail : t(`manage.stores.testNot.${result.status}`)}
            </div>
            <div className="flex justify-end gap-2">
              {result.status !== "ready" && <>
                <Button variant="danger" data-testid="add-store-remove" disabled={busy} className="mr-auto" onClick={() => void removeSaved()}>
                  {t("manage.stores.remove.button")}
                </Button>
                <Button data-testid="add-store-retry" disabled={busy} onClick={() => void retry()}>
                  {t("manage.stores.retry")}
                </Button>
              </>}
              <Button variant="primary" data-testid="add-store-done" onClick={onClose}>{t("manage.stores.done")}</Button>
            </div>
          </div>
        ) : <>
          <div className="flex flex-col gap-1.5">
            <span className={labelCls}>{t("manage.stores.provider")}</span>
            {ADDABLE.length > 4 && <Input value={q} onChange={e => setQ(e.target.value)} placeholder={t("manage.stores.filter")} className="h-8 text-[13px]" />}
            <div role="listbox" className="overflow-hidden rounded-lg border border-[var(--color-border)]" data-testid="add-store-providers">
              {shown.map(k => (
                <button
                  key={k} type="button" role="option" aria-selected={provider === k} data-provider={k}
                  onClick={() => setProvider(k)}
                  className={cn("flex w-full items-center gap-2 border-b border-[var(--color-border-soft)] px-3 py-2 text-left text-[13px] last:border-b-0",
                    provider === k ? "bg-[var(--color-accent)]/10" : "hover:bg-[var(--color-hover)]")}
                >
                  <StoreBadge kind={k} /><span className="font-medium">{PROVIDERS[k].label}</span>
                  <span className="ml-auto text-[12px] text-[var(--color-fg-dim)]">{t(`manage.stores.providerNote.${k}`)}</span>
                </button>
              ))}
            </div>
          </div>

          {accounts.state === "loading" && <div className="text-[12.5px] text-[var(--color-fg-dim)]">{t("manage.stores.accountsLoading")}</div>}
          {accounts.state === "not_installed" && (
            <div data-testid="add-store-not-installed" className="flex flex-col gap-1 rounded-md border border-[var(--color-warn)]/50 bg-[var(--color-warn)]/10 px-3 py-2.5 text-[12.5px]">
              <span className="font-medium">{t("manage.stores.notInstalled.title", { provider: p.label })}</span>
              <span className="text-[var(--color-fg-dim)]">{t("manage.stores.notInstalled.body")}</span>
              <span className="flex gap-3">
                {p.installUrl && (
                  <button type="button" data-testid="add-store-install" onClick={() => void openUrl(p.installUrl!).catch(() => {})} className="text-[var(--color-accent)] underline underline-offset-2">
                    {t("manage.stores.notInstalled.link")}
                  </button>
                )}
                <button type="button" onClick={load} className="text-[var(--color-accent)] underline underline-offset-2">{t("manage.stores.checkAgain")}</button>
              </span>
            </div>
          )}
          {accounts.state === "error" && (
            <div data-testid="add-store-error" className="text-[12.5px] text-[var(--color-err)]">{accounts.detail}</div>
          )}
          {accounts.state === "ok" && accounts.list.length === 0 && (
            <div data-testid="add-store-integration" className="flex flex-col gap-1 rounded-md border border-[var(--color-border)] bg-[var(--color-bg-1)] px-3 py-2.5 text-[12.5px]">
              <span className="font-medium">{t("manage.stores.integration.title")}</span>
              <ol className="list-decimal pl-5 text-[var(--color-fg-dim)]">
                <li>{t(`manage.stores.integration.${provider}.step1`)}</li>
                <li>{t(`manage.stores.integration.${provider}.step2`)}</li>
                <li>{t(`manage.stores.integration.${provider}.step3`)}</li>
              </ol>
              <button type="button" onClick={load} className="self-start text-[var(--color-accent)] underline underline-offset-2">{t("manage.stores.checkAgain")}</button>
            </div>
          )}
          {accounts.state === "ok" && accounts.list.length > 0 && <>
            <label className="flex flex-col gap-1">
              <span className={labelCls}>{t("manage.stores.account")}</span>
              <select data-testid="add-store-account" value={account} onChange={e => { const a = accounts.list.find(x => x.id === e.target.value); if (a) pick(a); }} className={field}>
                {!account && <option value="" />}
                {accounts.list.map(a => <option key={a.id} value={a.id}>{a.email ? `${a.email} · ${a.url}` : a.url}</option>)}
              </select>
              {taken && <span data-testid="add-store-taken" className="text-[12px] text-[var(--color-err)]">{t("manage.stores.taken")}</span>}
            </label>
            <label className="flex flex-col gap-1">
              <span className={labelCls}>{t("manage.stores.name")}</span>
              <Input data-testid="add-store-name" value={name} onChange={e => { setName(e.target.value); nameTouched.current = true; }} />
              {nameTaken && <span data-testid="add-store-name-taken" className="text-[12px] text-[var(--color-err)]">{t("manage.stores.nameTaken")}</span>}
            </label>
          </>}

          <div data-testid="add-store-blocks" className="flex flex-col gap-1.5 rounded-md border border-[var(--color-border-soft)] bg-[var(--color-bg)] px-3 py-2.5 text-[12.5px]">
            <Eyebrow className="flex items-center gap-1.5"><ShieldOff className="h-3.5 w-3.5" />{t("manage.stores.blocksTitle")}</Eyebrow>
            <ul className="list-disc pl-5 text-[var(--color-fg-dim)]">
              {p.blocks.map(b => <li key={b}>{t(`manage.stores.blocks.${b}`)}</li>)}
            </ul>
            {!p.caps.unattended && <span className="text-[var(--color-fg-dim)]">{t("manage.stores.attendedNote", { provider: p.label })}</span>}
          </div>

          <div className="flex justify-end gap-2">
            <Button onClick={onClose}>{t("common:cancel")}</Button>
            <Button variant="primary" data-testid="add-store-submit" disabled={!ok || busy} onClick={() => void submit()}>{t("manage.stores.submit")}</Button>
          </div>
        </>}
      </div>
    </AppDialog>
  );
}
