import { useMemo, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { SearchInput } from '../components/ui/SearchInput';
import { Card, CardHeader } from '../components/ui/Card';
import { DataStamp } from '../components/ui/DataStamp';
import { KeyChip } from '../components/ui/KeyChip';
import { Segmented } from '../components/ui/Segmented';
import { EmptyState, ErrorState, LoadingBlock, Skeleton } from '../components/ui/States';
import { formatUtcDateTime } from '../utils/time';
import { useFederation } from '../features/federation/hooks/useFederation';
import { useGuardianObservability } from '../features/guardians/hooks/useGuardianObservability';
import { GuardianTable } from '../features/guardians/components/GuardianTable';
import { GuardianDetail } from '../features/guardians/components/GuardianDetail';
import { ConnectivityMatrix } from '../features/guardians/components/ConnectivityMatrix';
import { SeatBindingsPill } from '../features/guardians/components/GuardianBits';
import { ManifoldSeatMovements } from '../features/guardians/components/ManifoldSeatMovements';
import { seatBindingsExplanation } from '../features/guardians/lib/seatBindings';
import type { GuardianRow } from '../features/guardians/lib/guardianModel';
import { TopicHelp } from '../features/help/components/TopicHelp';
import { GUARDIAN_HELP } from '../features/help/lib/guardianTopics';

type Filter = 'all' | 'online' | 'offline' | 'issues';

function matches(row: GuardianRow, filter: Filter, search: string): boolean {
  if (filter === 'online' && row.state !== 'online') return false;
  if (filter === 'offline' && row.state === 'online') return false;
  if (filter === 'issues' && row.warnings.length === 0) return false;
  const needle = search.trim().toLowerCase();
  if (!needle) return true;
  return [String(row.id), row.configName, row.url, row.version, row.binding?.display_name, row.binding?.fman_pubkey]
    .some((value) => value?.toLowerCase().includes(needle));
}

export function FederationGuardians() {
  const { id, federation, config } = useFederation();
  const observability = useGuardianObservability(id, config);
  const { rows, live, seatBindings, matrix, history7d } = observability;
  const [searchParams, setSearchParams] = useSearchParams();
  const [filter, setFilter] = useState<Filter>('all');
  const [search, setSearch] = useState('');

  const selectedId = searchParams.get('guardian');
  const selected = rows.find((row) => String(row.id) === selectedId) ?? null;
  const select = (guardianId: number | null) => {
    const next = new URLSearchParams(searchParams);
    if (guardianId === null) next.delete('guardian');
    else next.set('guardian', String(guardianId));
    setSearchParams(next, { replace: guardianId === null });
  };
  const filtered = useMemo(() => rows.filter((row) => matches(row, filter, search)), [rows, filter, search]);
  const counts = {
    online: rows.filter((r) => r.state === 'online').length,
    offline: rows.filter((r) => r.state !== 'online').length,
    issues: rows.filter((r) => r.warnings.length > 0).length,
  };

  const broadcastKeys = config?.raw.global?.broadcast_public_keys ?? {};

  return (
    <div>

      <div className="space-y-4 sm:space-y-5">
        <Card aria-labelledby="guardians-title" padding="p-0" tour={live.data && filtered.length ? 'guardians-table' : undefined}>
          <div className="p-4 pb-3 sm:p-5 sm:pb-3">
            <CardHeader
              id="guardians-title"
              title="Guardians"
              help={<TopicHelp topic={GUARDIAN_HELP.table} />}
              description="Select a guardian for its health timeline, peer view and identity details"
              meta={<DataStamp kind="live" at={live.data?.generated_at} staleAfterSeconds={180} />}
              actions={
                <>
                  <SearchInput value={search} onChange={setSearch} label="Search guardians" placeholder="Name, id, version, key…" className="w-full sm:w-48" />
                  <Segmented
                    label="Show guardians"
                    value={filter}
                    onChange={setFilter}
                    options={[
                      { value: 'all', label: `All ${rows.length}` },
                      { value: 'online', label: `Online ${counts.online}` },
                      { value: 'offline', label: `Not online ${counts.offline}` },
                      { value: 'issues', label: `Issues ${counts.issues}` },
                    ]}
                  />
                </>
              }
            />
          </div>
          <div data-tour-figure className="px-2 pb-3 sm:px-3">
            {live.failed && !live.data && (
              <div className="px-2 pb-3">
                <ErrorState title="Could not load the live guardian status" message="Status and latency are unknown until it loads." onRetry={live.reload} />
              </div>
            )}
            {live.loading && !live.data ? (
              <div role="status" aria-label="Loading guardians" className="space-y-2">
                {Array.from({ length: config?.guardians.length || 4 }, (_, index) => (
                  <div key={index} className="flex h-40 flex-col gap-3 rounded-lg border border-line p-3 md:h-14 md:flex-row md:items-center">
                    <Skeleton className="h-5 w-2/5 rounded md:w-1/5" />
                    <Skeleton className="h-5 w-1/4 rounded md:w-1/6" />
                    <Skeleton className="mt-2 h-12 w-full rounded md:mt-0 md:h-5 md:flex-1" />
                  </div>
                ))}
              </div>
            ) : filtered.length === 0 ? (
              <div className="px-2"><EmptyState title="No guardian matches">Try another filter or search.</EmptyState></div>
            ) : (
              <GuardianTable rows={filtered} onSelect={select} />
            )}
          </div>
        </Card>


        <div className="grid grid-cols-1 gap-4 sm:gap-5 xl:grid-cols-2">
          <Card aria-labelledby="connectivity-title" className="min-w-0" tour={live.data && matrix.reporters.length ? 'guardians-connectivity' : undefined}>
            <CardHeader
              id="connectivity-title"
              title="Peer connectivity"
              help={<TopicHelp topic={GUARDIAN_HELP.connectivity} />}
              description="As each answering guardian reports it; the observer cannot see the P2P network itself"
            />
            <div data-tour-figure>{live.data ? <ConnectivityMatrix matrix={matrix} /> : <LoadingBlock label="Loading peer connectivity" rows={3} />}</div>
          </Card>

          <Card aria-labelledby="bindings-title" className="min-w-0" tour={seatBindings.data ? 'guardians-assignments' : undefined}>
            <CardHeader
              id="bindings-title"
              title="Manifold Guardian assignments"
              help={<TopicHelp topic={GUARDIAN_HELP.assignments} />}
              description="From the federation's consensus metadata"
              meta={seatBindings.data?.observed_at ? <DataStamp kind="live" at={seatBindings.data.observed_at} staleAfterSeconds={2 * 3600} /> : undefined}
            />
            {seatBindings.failed ? (
              <ErrorState title="Could not load Manifold Guardian assignments" onRetry={seatBindings.reload} />
            ) : !seatBindings.data ? (
              <LoadingBlock label="Loading Manifold Guardian assignments" rows={3} />
            ) : (
              <div data-tour-figure className="space-y-3">
                <SeatBindingsPill report={seatBindings.data} />
                <p className="text-xs leading-relaxed text-ink-3">{seatBindingsExplanation(seatBindings.data)}</p>
                {seatBindings.data.status === 'verified' && (
                  <div className="overflow-x-auto scrollbar-thin">
                    <table className="w-full min-w-[480px] text-xs">
                      <caption className="sr-only">Verified Manifold Guardian assignments</caption>
                      <thead className="text-left text-xs text-ink-3">
                        <tr>
                          <th scope="col" className="py-1.5 pr-3 font-medium">Guardian ID</th>
                          <th scope="col" className="py-1.5 pr-3 font-medium">Manifold Guardian</th>
                          <th scope="col" className="py-1.5 pr-3 font-medium">Key</th>
                          <th scope="col" className="py-1.5 font-medium">Signed</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-line">
                        {seatBindings.data.bindings.map((binding) => (
                          <tr key={binding.peer_id}>
                            <td className="py-2 pr-3 font-mono text-ink-2">{binding.peer_id}</td>
                            <td className="py-2 pr-3">
                              <Link to={`/manifold/guardians/${binding.fman_pubkey}`} className="font-mono text-manifold-ink hover:underline">{binding.display_name}</Link>
                            </td>
                            <td className="py-2 pr-3"><KeyChip value={binding.fman_pubkey} label={`Manifold Guardian key for guardian ${binding.peer_id}`} /></td>
                            <td className="py-2 text-ink-3">{formatUtcDateTime(binding.issued_at * 1000)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            )}
          </Card>
        </div>

        <ManifoldSeatMovements federationId={id} />
      </div>

      {selected && (
        <GuardianDetail
          row={selected}
          federation={{ id, name: federation.name || 'Unnamed federation' }}
          broadcastKey={broadcastKeys[String(selected.id)] ?? null}
          history7d={history7d.data}
          matrix={matrix}
          seatBindings={seatBindings.data}
          liveAt={live.data?.generated_at ?? null}
          onClose={() => select(null)}
        />
      )}
    </div>
  );
}
