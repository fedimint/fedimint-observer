import { Link } from 'react-router-dom';
import { buttonClass } from '../../../components/ui/controls';
import { ExplorerLink } from '../../../components/ui/ExplorerLink';
import { Icon } from '../../../components/ui/Icon';
import { StatusPill } from '../../../components/ui/Status';
import type { ClosureDonation, ClosureStatement } from '../../../types/api';
import { formatSats, httpsLink, isConfirmed, signerNames, signerSummary } from '../../../utils/closure';
import { shortMiddle } from '../../../utils/format';
import { explorerTxUrl } from '../../../utils/network';
import { formatUtcDate, formatUtcDateTime } from '../../../utils/time';
import { CopyInviteButton } from './MigrationNotice';

const LINK = 'underline hover:no-underline';

function Donation({ donation, network }: { donation: ClosureDonation; network: string | undefined }) {
  const recipientUrl = httpsLink(donation.recipient_url);
  const receiptUrl = httpsLink(donation.receipt_url);
  return (
    <li className="break-words">
      <strong className="font-semibold">{formatSats(donation.amount_sat)}</strong> to{' '}
      {recipientUrl ? (
        <a href={recipientUrl} target="_blank" rel="noopener noreferrer" className={LINK}>{donation.recipient}</a>
      ) : (
        donation.recipient
      )}
      {' · '}Transaction{' '}
      <ExplorerLink href={explorerTxUrl(donation.txid, network)} className={`font-mono ${LINK}`} title={donation.txid}>
        {shortMiddle(donation.txid, 8, 8)}
      </ExplorerLink>
      {receiptUrl && (
        <>
          {' · '}
          <a href={receiptUrl} target="_blank" rel="noopener noreferrer" className={LINK}>Receipt</a>
        </>
      )}
    </li>
  );
}

function Successor({ closure }: { closure: ClosureStatement }) {
  if (!closure.successor_id) return null;
  const name = closure.successor_name;
  return (
    <div className="mt-3">
      <p className="text-sm">Members moved to {name ? <strong>{name}</strong> : 'another federation'}.</p>
      <div className="mt-2">
        {name ? (
          <Link to={`/federations/${closure.successor_id}`} className={buttonClass('secondary', 'md')}>
            View {name}<Icon name="arrowRight" />
          </Link>
        ) : closure.successor ? (
          <CopyInviteButton invite={closure.successor} className={buttonClass('secondary', 'md')} />
        ) : (
          <span className="font-mono text-xs break-all" title="Federation ID">{closure.successor_id}</span>
        )}
      </div>
    </div>
  );
}

/** Banner with the closure statement a federation's guardians signed and published on Nostr */
export function ClosureNotice({ closure, network }: { closure: ClosureStatement; network: string | undefined }) {
  const confirmed = isConfirmed(closure);
  const closedAt = new Date(closure.closed_at * 1000);
  const issuedAt = new Date(closure.issued_at * 1000);
  const closed = closedAt.getTime() <= Date.now();
  const closedDate = <span title={formatUtcDateTime(closedAt)}>{formatUtcDate(closedAt)}</span>;
  const message = closure.message?.trim();

  return (
    <section
      aria-label="Closure statement"
      className={`mb-4 rounded-lg border p-4 ${
        confirmed ? 'border-line bg-surface-2 text-ink' : 'border-warn/30 bg-warn-soft text-warn-ink'
      }`}
    >
      <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <h2 className="text-base font-semibold">
          {confirmed ? <>{closed ? 'Closed' : 'Closes'} on {closedDate}</> : 'Unconfirmed closure statement'}
        </h2>
        <StatusPill tone={confirmed ? 'ok' : 'warn'} title={signerNames(closure.signers)}>
          {signerSummary(closure)}
        </StatusPill>
      </div>
      <p className={`mt-1 text-sm ${confirmed ? 'text-ink-2' : ''}`}>
        {confirmed ? (
          <>
            Its guardians signed this statement on{' '}
            <span title={formatUtcDateTime(issuedAt)}>{formatUtcDate(issuedAt)}</span> and published it on Nostr.
          </>
        ) : (
          <>
            A statement that this federation {closed ? 'closed' : 'closes'} on {closedDate} has fewer than the{' '}
            {closure.threshold} guardian signatures the federation needed to act.
          </>
        )}
      </p>

      {confirmed && <Successor closure={closure} />}

      {confirmed && closure.donations.length > 0 && (
        <div className="mt-3">
          <h3 className="text-sm font-semibold">Donations of leftover funds</h3>
          <ul className="mt-1 space-y-1 text-sm">
            {closure.donations.map((donation, index) => (
              <Donation key={index} donation={donation} network={network} />
            ))}
          </ul>
        </div>
      )}

      {confirmed && message && (
        <blockquote className="mt-3 border-l-2 border-line-strong pl-3 text-sm whitespace-pre-wrap break-words">
          {message}
        </blockquote>
      )}

      <p className={`mt-3 text-xs ${confirmed ? 'text-ink-3' : ''}`}>
        The observer checked the guardians' signatures, not what the statement says.
      </p>
    </section>
  );
}
