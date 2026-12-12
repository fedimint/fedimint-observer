import { formatUtcDate, formatUtcDateTime } from '../../../utils/time';

/** Banner on a federation the observer lists as shut down after 30 days of unanswered polls */
export function PresumedShutDownNotice({ since, announced }: { since: number; announced: boolean }) {
  const silentSince = new Date(since * 1000);
  return (
    <div className="mb-4 rounded-lg border border-crit/30 bg-crit-soft p-3 text-sm text-crit-ink">
      <strong>Presumed shut down</strong>
      {': '}no guardian has answered the observer's polls since{' '}
      <span title={formatUtcDateTime(silentSince)}>{formatUtcDate(silentSince)}</span> (UTC).
      {' '}{announced ? 'This is not its announced shutdown' : 'The federation announced no shutdown'}; it lifts as soon as any guardian answers.
    </div>
  );
}
