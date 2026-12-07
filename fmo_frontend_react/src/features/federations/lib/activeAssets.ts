import type { FedimintTotals } from '../../../types/api';

const SCOPE = 'Bitcoin held by active public federations listed on this Observer';

export type ActiveAssetsStat =
  | { kind: 'unavailable'; title: string }
  | { kind: 'held'; msat: number; title: string; coverage: string | null };

/** Unknown balances are excluded from the custody subtotal. */
export function activeAssetsStat(totals: FedimintTotals | null | undefined): ActiveAssetsStat {
  const held = totals?.active_assets;
  const unknown = totals?.active_assets_unknown ?? 0;
  if (held == null) {
    const reason =
      totals?.active_assets_unknown != null && unknown > 0
        ? 'no active federation has reported a balance yet'
        : 'asset data could not be read';
    return { kind: 'unavailable', title: `${SCOPE}. Unavailable because ${reason}.` };
  }
  if (unknown === 0) {
    return { kind: 'held', msat: held, title: `${SCOPE}.`, coverage: null };
  }
  const reporting = totals?.active_assets_reporting;
  const coverage = reporting == null
    ? `${unknown} missing a balance`
    : `${reporting} of ${reporting + unknown} active public federations counted`;
  return {
    kind: 'held',
    msat: held,
    title: `${SCOPE}. The total includes available balances.`,
    coverage,
  };
}
