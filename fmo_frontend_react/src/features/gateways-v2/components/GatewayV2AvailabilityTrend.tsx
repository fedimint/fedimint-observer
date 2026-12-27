import type { GatewayV2AvailabilityBucket, GatewayWindow } from '../../../types/api';
import { card, muted } from '../../../components/ui/styles';
import { GatewayAvailabilityChart } from './GatewayAvailabilityChart';
import { TopicHelp } from '../../help/components/TopicHelp';
import { figureFocus } from '../../../utils/figureFocus';
import { GATEWAY_V2_HELP } from '../../help/lib/gatewayTopics';

/** Probes of every gateway of the module instance, bucketed on the server */
export function GatewayV2AvailabilityTrend({ trend, timeWindow }: { trend: GatewayV2AvailabilityBucket[]; timeWindow: GatewayWindow }) {
  const hasSamples = trend.some((bucket) => bucket.samples > 0);
  return (
    <section data-tour={hasSamples ? 'gateways-v2-trend' : undefined} className={`${card} mb-4 p-4 sm:p-5`}>
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <h2 className="text-base font-semibold">Gateway availability trend ({timeWindow.toUpperCase()})</h2>
          <TopicHelp topic={GATEWAY_V2_HELP.trend} />
        </div>
        <span className={`text-xs ${muted}`}>Gaps mean no observation · UTC</span>
      </div>
      {hasSamples ? (
        <div data-tour-figure={figureFocus(trend.map((bucket) => (bucket.samples ? bucket.online_samples / bucket.samples : null)), 1, { top: 12, height: 160, of: 208 })}><GatewayAvailabilityChart buckets={trend} /></div>
      ) : (
        <div className={`flex h-52 flex-col items-center justify-center gap-2 text-center text-sm ${muted}`}>
          <span>No probe history yet</span>
          <span className="text-xs">Availability will appear as gateway checks are recorded.</span>
        </div>
      )}
    </section>
  );
}
