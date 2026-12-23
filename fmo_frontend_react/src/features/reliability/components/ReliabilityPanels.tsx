import { useMemo, useState, type ReactNode } from 'react';
import { Card, CardHeader } from '../../../components/ui/Card';
import { Select } from '../../../components/ui/Select';
import { EmptyState, ErrorState, Skeleton } from '../../../components/ui/States';
import type { GuardianHealthHistory, GuardianHealthWindow } from '../../../types/api';
import { hasPolls, hasTimings, offlinePeriods, type GuardianRow, type Resilience } from '../../guardians/lib/guardianModel';
import { TopicHelp } from '../../help/components/TopicHelp';
import { FEDERATION_HELP } from '../../help/lib/federationTopics';
import { EventTimeline, type TimelineEvent } from './EventTimeline';
import { LatencyTrendChart, ReachabilityChart } from './ReliabilityCharts';

function ChartSkeleton({ height = 220 }: { height?: number }) {
  return (
    <div role="status" aria-label="Loading chart" style={{ height }}>
      <Skeleton className="h-full w-full rounded-lg" />
    </div>
  );
}

interface ReliabilityPanelsProps {
  history: { data: GuardianHealthHistory | null; failed: boolean; switching: boolean; reload: () => void };
  window: GuardianHealthWindow;
  rows: readonly GuardianRow[];
  resilience: Resilience;
}

/** Reachability, offline periods and latency of a federation's guardians over one window */
export function ReliabilityPanels({ history, window, rows, resilience: res }: ReliabilityPanelsProps) {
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

  const polled = useMemo(() => history.data !== null && hasPolls(history.data, rows.map((row) => row.id)), [history.data, rows]);
  const timed = history.data !== null && trendRow !== null && hasTimings(history.data, trendRow.id);

  const historyBody = (render: () => ReactNode) =>
    history.failed ? (
      <ErrorState title="Could not load the health history" onRetry={history.reload} />
    ) : !history.data || rows.length === 0 ? (
      <ChartSkeleton />
    ) : history.data.guardians.length === 0 ? (
      <EmptyState icon="clock" title="No health samples in this window" />
    ) : render();

  return (
    <div aria-busy={history.switching} className={`space-y-4 transition-opacity duration-200 sm:space-y-5 ${history.switching ? 'opacity-55' : ''}`}>
      <div className="grid gap-4 sm:gap-5 xl:grid-cols-5">
        <Card className="min-w-0 xl:col-span-3" aria-labelledby="reachability-title" tour={polled ? 'reliability-reachability' : undefined}>
          <CardHeader
            id="reachability-title"
            title="Historical reachability"
            help={<TopicHelp topic={FEDERATION_HELP.reachability} />}
            description="Guardians answering the observer's polls, averaged per period, against the consensus threshold"
          />
          <div data-tour-figure>{historyBody(() => <ReachabilityChart history={history.data!} rows={rows} res={res} />)}</div>
        </Card>
        <Card className="min-w-0 xl:col-span-2" aria-labelledby="offline-title" tour={polled ? 'reliability-offline' : undefined}>
          <CardHeader
            id="offline-title"
            title="Offline periods"
            help={<TopicHelp topic={FEDERATION_HELP.offlinePeriods} />}
            description="Guardians that answered none of the observer's polls for an extended period"
          />
          {!history.data && !history.failed ? <ChartSkeleton /> : (
            <div data-tour-figure className="max-h-80 overflow-y-auto pr-1 scrollbar-thin">
              <EventTimeline events={events} emptyText={`No guardian was offline for an extended period in the last ${history.data?.window ?? window}`} />
            </div>
          )}
        </Card>
      </div>

      <div>
        <Card className="min-w-0" aria-labelledby="latency-trend-title" tour={timed ? 'reliability-latency' : undefined}>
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
          <div data-tour-figure>{historyBody(() => (trendRow ? <LatencyTrendChart history={history.data!} row={trendRow} /> : null))}</div>
        </Card>
      </div>

    </div>
  );
}
