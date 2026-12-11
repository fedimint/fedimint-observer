import { formatUtcDate, formatUtcDateTime } from '../../../utils/time';

/** Banner on a federation the observer lists as shut down after 30 days without a guardian answering */
export function PresumedShutDownNotice({ since }: { since: number }) {
  const silentSince = new Date(since * 1000);
  return (
    <div className="mb-4 rounded-lg border border-crit/30 bg-crit-soft p-3 text-sm text-crit-ink">
      <strong>Presumed shut down</strong>
      {': '}no guardian has answered the observer since{' '}
      <span title={formatUtcDateTime(silentSince)}>{formatUtcDate(silentSince)}</span> (UTC).
      {' '}The federation announced no shutdown; it returns to the active list if a guardian answers again.
    </div>
  );
}
