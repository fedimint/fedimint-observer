import { FEDERATION_HELP } from './federationTopics.ts';
import { GATEWAY_HELP, GATEWAY_V2_HELP } from './gatewayTopics.ts';
import { GUARDIAN_HELP } from './guardianTopics.ts';
import { HOME_HELP } from './homeTopics.ts';
import type { HelpTopic } from './topic.ts';
import type { TourId } from './tourRoutes.ts';

export interface TourStep {
  target: string;
  topic: HelpTopic;
}

const home: TourStep[] = [
  { target: 'home-federations', topic: HOME_HELP.federations },
  { target: 'home-custody', topic: HOME_HELP.custody },
  { target: 'home-weekly', topic: HOME_HELP.weeklyVolume },
  { target: 'home-lifetime', topic: HOME_HELP.lifetimeVolume },
  { target: 'home-assets', topic: HOME_HELP.totalAssets },
  { target: 'home-activity', topic: HOME_HELP.activity },
];

const federation: TourStep[] = [
  { target: 'fed-status', topic: FEDERATION_HELP.status },
  { target: 'fed-reachable', topic: FEDERATION_HELP.reachable },
  { target: 'fed-threshold', topic: FEDERATION_HELP.threshold },
  { target: 'fed-manifold', topic: FEDERATION_HELP.manifold },
  { target: 'fed-availability', topic: FEDERATION_HELP.availability },
  { target: 'fed-invite', topic: FEDERATION_HELP.invite },
  { target: 'guardians-table', topic: GUARDIAN_HELP.table },
  { target: 'guardians-connectivity', topic: GUARDIAN_HELP.connectivity },
  { target: 'guardians-assignments', topic: GUARDIAN_HELP.assignments },
  { target: 'reliability-reachability', topic: FEDERATION_HELP.reachability },
  { target: 'reliability-offline', topic: FEDERATION_HELP.offlinePeriods },
  { target: 'reliability-latency', topic: FEDERATION_HELP.latency },
  { target: 'activity-total', topic: FEDERATION_HELP.activityTotal },
  { target: 'activity-chart', topic: FEDERATION_HELP.activityChart },
  { target: 'utxo-inventory', topic: FEDERATION_HELP.utxos },
  { target: 'wallet-balance', topic: FEDERATION_HELP.wallet },
  { target: 'wallet-history', topic: FEDERATION_HELP.balanceHistory },
  { target: 'wallet-operations', topic: FEDERATION_HELP.operations },
  { target: 'fed-config', topic: FEDERATION_HELP.config },
];

const gateways: TourStep[] = [
  { target: 'gateways-summary', topic: GATEWAY_HELP.gateways },
  { target: 'gateways-uptime', topic: GATEWAY_HELP.uptime },
  { target: 'gateways-trend', topic: GATEWAY_HELP.trend },
  { target: 'gateways-availability', topic: GATEWAY_HELP.availability },
  { target: 'gateways-activity', topic: GATEWAY_HELP.activity },
];

const gatewaysV2: TourStep[] = [
  { target: 'gateways-v2-online', topic: GATEWAY_V2_HELP.onlineNow },
  { target: 'gateways-v2-probes', topic: GATEWAY_V2_HELP.probeSuccess },
  { target: 'gateways-v2-trend', topic: GATEWAY_V2_HELP.trend },
  { target: 'gateways-v2-availability', topic: GATEWAY_V2_HELP.availability },
  { target: 'gateways-v2-fees', topic: GATEWAY_V2_HELP.fees },
  { target: 'gateways-v2-contracts', topic: GATEWAY_V2_HELP.contracts },
];

/** The nearest present step after (1) or before (-1) the given one, in tour order */
export function stepBeside(order: readonly TourStep[], present: readonly TourStep[], from: TourStep, direction: 1 | -1): TourStep | undefined {
  const position = order.indexOf(from);
  return direction === 1
    ? present.find((step) => order.indexOf(step) > position)
    : present.filter((step) => order.indexOf(step) < position).at(-1);
}

/** The step to show once the present ones changed: the same one while it is there, else the next one, else the last */
export function keepStep(order: readonly TourStep[], present: readonly TourStep[], shown: TourStep | undefined): TourStep | undefined {
  if (!shown) return present[0];
  return present.includes(shown) ? shown : stepBeside(order, present, shown, 1) ?? present.at(-1);
}

export const TOURS: Record<TourId, readonly TourStep[]> = { home, federation, gateways, gatewaysV2 };
