import { useMemo, useState, type ReactNode } from 'react';
import { Select } from '../components/ui/Select';
import type { GuardianHealthWindow } from '../types/api';
import { Card, CardHeader } from '../components/ui/Card';
import { DataStamp } from '../components/ui/DataStamp';
import { Segmented } from '../components/ui/Segmented';
import { EmptyState, ErrorState, Skeleton } from '../components/ui/States';
import { useFederation } from '../features/federation/hooks/useFederation';
import { prefetchGuardianHistory, useGuardianHistory, useGuardianObservability } from '../features/guardians/hooks/useGuardianObservability';
import { offlinePeriods } from '../features/guardians/lib/guardianModel';
import { WINDOW_OPTIONS } from '../features/guardians/lib/heatmap';
import {
  LatencyTrendChart,
  ReachabilityChart,
} from '../features/reliability/components/ReliabilityCharts';
import { EventTimeline, type TimelineEvent } from '../features/reliability/components/EventTimeline';
import { TopicHelp } from '../features/help/components/TopicHelp';
import { FEDERATION_HELP } from '../features/help/lib/federationTopics';

function ChartSkeleton({ height = 220 }: { height?: number }) {
  return (
    <div role="status" aria-label="Loading chart" style={{ height }}>
      <Skeleton className="h-full w-full rounded-lg" />
    </div>
  );
}

export function FederationReliability() {
  const { id, config } = useFederation();
  const observability = useGuardianObservability(id, config);
  const { rows, resilience: res } = observability;
  const [window, setWindow] = useState<GuardianHealthWindow>('7d');
  const history = useGuardianHistory(id, window);
  const [trendGuardian, setTrendGuardian] = useState<number | null>(null);
  const trendRow = rows.find((row) => row.id === trendGuardian) ?? rows[0] ?? null;

  const events = useMemo<TimelineEvent[]>(() => {
    const list: TimelineEvent[] = [];
    if (history.data) {
      const minSlots = history.data.window === '30d' ? 1 : 2;
      for (const row of rows) {
        for (const period of offlinePeriods(history.data, row.id, minSlots)) {
          list.push({
            id: `offline-${row.id}-${period.start}`,
            at: period.start,
            end: period.end,
            ongoing: period.ongoing,
            tone: period.ongoing ? 'crit' : 'warn',
            kind: 'historical',
            title: `Guardian ${row.id}${row.configName ? ` (${row.configName})` : ''} did not answer any poll`,
          });
        }
      }
    }
    return list;
  }, [history.data, rows]);

  const charted = Boolean(history.data?.guardians.length && rows.length);

  const historyBody = (render: () => ReactNode) =>
    history.failed ? (
      <ErrorState title="Could not load the health history" onRetry={history.reload} />
    ) : !history.data || rows.length === 0 ? (
      <ChartSkeleton />
    ) : history.data.guardians.length === 0 ? (
      <EmptyState icon="clock" title="No health samples in this window" />
    ) : render();

  return (
    <div>

      <div className="mb-4 flex flex-col-reverse gap-2 sm:mb-5 sm:flex-row sm:items-center sm:justify-between">
        <DataStamp kind="historical" at={history.data?.generated_at} scope={`${history.data?.window ?? window} window`} />

        <div className="self-start sm:self-auto">
          <Segmented
            label="Time range"
            options={WINDOW_OPTIONS}
            value={window}
            onChange={setWindow}
            onIntent={(next) => prefetchGuardianHistory(id, next)}
          />
        </div>
      </div>

      <div aria-busy={history.switching} className={`space-y-4 transition-opacity duration-200 sm:space-y-5 ${history.switching ? 'opacity-55' : ''}`}>
        <div className="grid gap-4 sm:gap-5 xl:grid-cols-5">
          <Card className="min-w-0 xl:col-span-3" aria-labelledby="reachability-title" tour={charted ? 'reliability-reachability' : undefined}>
            <CardHeader
              id="reachability-title"
              title="Historical reachability"
              help={<TopicHelp topic={FEDERATION_HELP.reachability} />}
              description="Guardians answering the observer's polls, averaged per period, against the consensus threshold"
            />
            {historyBody(() => <ReachabilityChart history={history.data!} rows={rows} res={res} />)}
          </Card>
          <Card className="min-w-0 xl:col-span-2" aria-labelledby="offline-title" tour={history.data ? 'reliability-offline' : undefined}>
            <CardHeader
              id="offline-title"
              title="Offline periods"
              help={<TopicHelp topic={FEDERATION_HELP.offlinePeriods} />}
              description="Guardians that answered none of the observer's polls for an extended period"
            />
            {!history.data && !history.failed ? <ChartSkeleton /> : (
              <div className="max-h-80 overflow-y-auto pr-1 scrollbar-thin">
                <EventTimeline events={events} emptyText={`No guardian was offline for an extended period in the last ${history.data?.window ?? window}`} />
              </div>
            )}
          </Card>
        </div>

        <div>
          <Card className="min-w-0" aria-labelledby="latency-trend-title" tour={charted ? 'reliability-latency' : undefined}>
            <CardHeader
              id="latency-trend-title"
              title="Latency over time"
              help={<TopicHelp topic={FEDERATION_HELP.latency} />}
              description="Mean response time of one guardian per period"
              actions={rows.length > 0 && (
                <label className="inline-flex items-center gap-2 text-xs text-ink-3">
                  Guardian
                  <Select value={trendRow?.id ?? ''} onChange={(event) => setTrendGuardian(Number(event.target.value))}>
                    {rows.map((row) => (
                      <option key={row.id} value={row.id}>{row.id}{row.configName ? ` · ${row.configName}` : ''}</option>
                    ))}
                  </Select>
                </label>
              )}
            />
            {historyBody(() => (trendRow ? <LatencyTrendChart history={history.data!} row={trendRow} /> : null))}
          </Card>
        </div>

      </div>
    </div>
  );
}
