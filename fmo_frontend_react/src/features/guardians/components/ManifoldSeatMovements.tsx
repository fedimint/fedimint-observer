import { useCallback } from 'react';
import { Card, CardHeader } from '../../../components/ui/Card';
import { CursorPager } from '../../../components/ui/CursorPager';
import { KeyChip } from '../../../components/ui/KeyChip';
import { EmptyState, ErrorState, LoadingBlock } from '../../../components/ui/States';
import { useCursorPages } from '../../../hooks/useCursorPages';
import { api } from '../../../services/api';
import type { ManifoldSeatMovementsPage } from '../../../types/api';
import { formatUtcDateTime } from '../../../utils/time';
import { TopicHelp } from '../../help/components/TopicHelp';
import { GUARDIAN_HELP } from '../../help/lib/guardianTopics';

const PAGE_SIZE = 10;
const REFRESH_MS = 60_000;
const nextAfter = (page: ManifoldSeatMovementsPage) => page.next_after;

export function ManifoldSeatMovements({ federationId }: { federationId: string }) {
  const fetchPage = useCallback(
    (after: string | undefined, signal: AbortSignal) => api.getManifoldSeatMovements(federationId, PAGE_SIZE, after, signal),
    [federationId],
  );
  const pages = useCursorPages({ fetchPage, nextCursor: nextAfter, refreshMs: REFRESH_MS });

  return (
    <Card aria-labelledby="seat-movements-title">
      <CardHeader
        id="seat-movements-title"
        title="Manifold Guardian changes"
        help={<TopicHelp topic={GUARDIAN_HELP.changes} />}
        description="History of the verified assignments"
      />
      {pages.error && (
        <ErrorState
          title={pages.error.kind === 'page' ? 'Could not load that page of changes' : 'Could not load Manifold Guardian changes'}
          onRetry={pages.error.kind === 'refresh' ? pages.restart : undefined}
        />
      )}
      {!pages.page && !pages.error && <LoadingBlock label="Loading Manifold Guardian changes" rows={2} />}
      {pages.page?.items.length === 0 && <EmptyState icon="clock" title="No Manifold Guardian changes observed" />}
      {pages.page && pages.page.items.length > 0 && (
        <ol className="divide-y divide-line">
          {pages.page.items.map((movement) => (
            <li key={movement.id} className="grid gap-3 py-3 first:pt-0 last:pb-0 md:grid-cols-3 md:gap-4">
              <div>
                <p className="text-sm font-medium text-ink">Guardian {movement.peer_id}</p>
                <p className="mt-0.5 text-xs text-ink-3">
                  First observed <time dateTime={movement.observed_at}>{formatUtcDateTime(movement.observed_at)}</time>
                </p>
              </div>
              <dl className="grid min-w-0 gap-2.5 sm:grid-cols-2 md:col-span-2">
                <div className="min-w-0">
                  <dt className="text-xs text-ink-3">Previous Manifold Guardian</dt>
                  <dd className="mt-0.5 space-y-1">
                    <p className="break-words font-mono text-sm text-ink">{movement.previous_display_name}</p>
                    <KeyChip value={movement.previous_fman_pubkey} label={`previous Manifold Guardian key for guardian ${movement.peer_id}`} />
                  </dd>
                </div>
                <div className="min-w-0">
                  <dt className="text-xs text-ink-3">New Manifold Guardian</dt>
                  <dd className="mt-0.5 space-y-1">
                    <p className="break-words font-mono text-sm text-ink">{movement.new_display_name}</p>
                    <KeyChip value={movement.new_fman_pubkey} label={`new Manifold Guardian key for guardian ${movement.peer_id}`} />
                  </dd>
                </div>
              </dl>
            </li>
          ))}
        </ol>
      )}
      {(pages.hasNext || pages.onLaterPage) && (
        <div className="mt-3 border-t border-line pt-3">
          <CursorPager
            label="Manifold Guardian change pages"
            page={pages.pageNumber}
            hasNext={pages.hasNext}
            loading={pages.loadingPage}
            onPrevious={pages.previous}
            onNext={pages.next}
          />
        </div>
      )}
    </Card>
  );
}
