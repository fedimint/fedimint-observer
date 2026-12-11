import type { FedimintTotals } from '../../../types/api';

const SCOPE = 'The balances reported by the active public federations listed on this Observer. Offline and shut-down federations are left out, so a federation going offline lowers this total without any BTC leaving it';

export interface FederationRingCounts {
  active: number;
  offline: number;
  total: number;
}

/** Active and offline counts from the same `/federations/totals` snapshot. */
export function federationRingCounts(totals: FedimintTotals | null | undefined): FederationRingCounts | null {
  const active = totals?.active_federations;
  const offline = totals?.offline_federations;
  if (active == null || offline == null) return null;
  const total = active + offline;
  return total > 0 ? { active, offline, total } : null;
}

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
        ? 'no active public federation has reported a balance yet'
        : 'asset data could not be read';
    return { kind: 'unavailable', title: `${SCOPE}. Unavailable because ${reason}.` };
  }
  const reporting = totals?.active_assets_reporting;
  if (unknown === 0) {
    const coverage = reporting == null ? null : `${reporting} active public ${reporting === 1 ? 'federation' : 'federations'}`;
    return { kind: 'held', msat: held, title: `${SCOPE}.`, coverage };
  }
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
