import { PROVIDERS, type StoreKind } from "@/lib/stores";
import { cn } from "@/lib/utils";

/** The provider's two letters. Neutral on purpose: colour means status. */
export function StoreBadge({ kind, className }: { kind: StoreKind; className?: string }) {
  const p = PROVIDERS[kind];
  return (
    <span
      data-store-badge={kind}
      title={p?.label}
      className={cn("inline-flex h-5 w-6 shrink-0 items-center justify-center rounded border border-[var(--color-border)] bg-[var(--color-bg-2)] font-mono text-[10.5px] font-semibold text-[var(--color-fg-dim)]", className)}
    >
      {p?.badge ?? "??"}
    </span>
  );
}
