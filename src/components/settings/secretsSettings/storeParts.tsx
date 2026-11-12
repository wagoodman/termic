// Small pieces every store screen shares: the provider badge, the status
// chip, and the filterable store list (pickers are lists, never a row of
// buttons, so a third provider fits without a redesign).

import { useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, Check, Lock, Plus } from "lucide-react";
import type { StoreStatus } from "@/lib/types";
import { Input } from "@/components/ui/Input";
import { cn } from "@/lib/utils";
import { PROVIDERS, type UiStore } from "@/lib/stores";
import { StoreBadge } from "@/components/secretsUi/StoreBadge";

export { StoreBadge };

/** A store's status as a chip. Undefined reads as checking. */
export function StoreStatusChip({ status }: { status: StoreStatus | undefined }) {
  const { t } = useTranslation("secrets");
  const st = status?.status ?? "checking";
  const look: Record<string, { cls: string; icon?: React.ReactNode }> = {
    ready: { cls: "text-[var(--color-ok)]", icon: <Check className="h-3.5 w-3.5" /> },
    locked: { cls: "text-[var(--color-warn)]", icon: <Lock className="h-3.5 w-3.5" /> },
    signed_out: { cls: "text-[var(--color-warn)]", icon: <AlertTriangle className="h-3.5 w-3.5" /> },
    not_installed: { cls: "text-[var(--color-err)]", icon: <AlertTriangle className="h-3.5 w-3.5" /> },
    error: { cls: "text-[var(--color-fg-faint)]", icon: <AlertTriangle className="h-3.5 w-3.5" /> },
    checking: { cls: "text-[var(--color-fg-faint)]" },
  };
  const l = look[st] ?? look.error;
  return (
    <span data-store-status={st} title={status?.status === "error" ? status.detail : undefined} className={cn("inline-flex items-center gap-1.5", l.cls)}>
      {l.icon}{t(`manage.stores.status.${st in look ? st : "error"}`)}
    </span>
  );
}

/** A filterable list of stores to pick one from, with each store's status
 *  and an "Add a store…" row at the end when `onAdd` is given. */
export function StoreList({ stores, status, value, onPick, onAdd, testid = "store-list" }: {
  stores: UiStore[]; status: Record<string, StoreStatus>; value: string | null;
  onPick: (id: string) => void; onAdd?: () => void; testid?: string;
}) {
  const { t } = useTranslation("secrets");
  const [q, setQ] = useState("");
  const needle = q.trim().toLowerCase();
  const shown = stores.filter(s => !needle || s.name.toLowerCase().includes(needle) || PROVIDERS[s.kind]?.label.toLowerCase().includes(needle));
  const row = "flex w-full items-center gap-2 px-3 py-2 text-left text-[13px]";
  return (
    <div className="flex flex-col gap-1.5" data-testid={testid}>
      {/* ponytail: the filter shows once the list stops fitting at a glance */}
      {stores.length > 4 && (
        <Input data-testid={`${testid}-filter`} value={q} placeholder={t("manage.stores.filter")} onChange={e => setQ(e.target.value)} className="h-8 text-[13px]" />
      )}
      <div role="listbox" className="overflow-hidden rounded-lg border border-[var(--color-border)]">
        {shown.map(s => (
          <button
            key={s.id}
            type="button"
            role="option"
            aria-selected={value === s.id}
            data-store-option={s.id}
            onClick={() => onPick(s.id)}
            className={cn(row, "border-b border-[var(--color-border-soft)] last:border-b-0",
              value === s.id ? "bg-[var(--color-accent)]/10" : "hover:bg-[var(--color-hover)]")}
          >
            <StoreBadge kind={s.kind} />
            <span className="min-w-0 flex-1 truncate font-medium">{s.name}</span>
            <span className="text-[12px]"><StoreStatusChip status={status[s.id]} /></span>
          </button>
        ))}
        {onAdd && (
          <button type="button" data-testid={`${testid}-add`} onClick={onAdd} className={cn(row, "border-t border-[var(--color-border-soft)] text-[var(--color-accent)] hover:bg-[var(--color-hover)]")}>
            <Plus className="h-3.5 w-3.5" />{t("manage.stores.addRow")}
          </button>
        )}
      </div>
    </div>
  );
}
