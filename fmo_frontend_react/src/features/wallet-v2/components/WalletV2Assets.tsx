import { useMemo, useState, type ReactNode } from 'react';
import { TOGGLE_OFF, TOGGLE_ON } from '../../../components/ui/controls';
import type { WalletV2OnChainTransaction } from '../../../types/api';
import { figureFocus } from '../../../utils/figureFocus';
import { asBitcoin } from '../../../utils/format';
import { formatUtcDateTime } from '../../../utils/time';
import { historyAlert, historyContent, type HistoryError } from '../../../utils/walletHistory';
import { card, muted } from '../../../components/ui/styles';
import { button } from '../lib/styles';
import { OperationCard } from './OperationCard';

import { WalletV2ChainChart } from './WalletV2ChainChart';
import { TopicHelp } from '../../help/components/TopicHelp';
import { FEDERATION_HELP } from '../../help/lib/federationTopics';

type MobileView = 'chart' | 'operations';
type OperationFilter = 'all' | 'deposits' | 'withdrawals';

interface WalletV2AssetsProps {
  balance: number | null | undefined;
  transactions: WalletV2OnChainTransaction[];

  loaded: boolean;
  error: HistoryError | null;
  network?: string;
  observedAt?: string | null;
  stale?: boolean;
  balanceStale?: boolean;
  balanceObservedAt?: string | null;

  pager?: ReactNode;
}


export function WalletV2Assets({ balance, transactions, loaded, error, network, observedAt, stale, balanceStale, balanceObservedAt, pager }: WalletV2AssetsProps) {
  const [mobileView, setMobileView] = useState<MobileView>('chart');
  const [filter, setFilter] = useState<OperationFilter>('all');
  const [newestFirst, setNewestFirst] = useState(true);
  const ordered = useMemo(() => [...transactions].sort((a, b) => b.index - a.index), [transactions]);
  const latest = ordered[0];
  const balances = ordered.map((tx) => tx.output_msat);
  const visible = ordered.filter((tx) => filter === 'all' || (filter === 'deposits' ? tx.output_msat >= tx.input_msat : tx.output_msat < tx.input_msat));
  if (!newestFirst) visible.reverse();
  const content = historyContent(loaded, error, ordered.length);
  const alert = historyAlert(loaded, error);
  const tile = (value: string | number) => content === 'loading' ? 'Loading…' : content === 'unavailable' ? 'Unavailable' : value;

  return (
    <div className="space-y-4">
      <section className={`${card} p-4 sm:p-5`} aria-labelledby="wallet-details-title">
        <h4 id="wallet-details-title" className="text-base font-medium text-ink">About this wallet</h4>
        <p className={`mt-2 text-sm ${muted}`}>Wallet v2 holds the federation's funds in a single UTXO: deposits merge into it and withdrawals peel from it. History is reported by the guardians, and recent operations may still be pending on Bitcoin.</p>
      </section>

      <section data-tour={balance != null && (content === 'ready' || content === 'empty') ? 'wallet-balance' : undefined} className={`${card} p-4 sm:p-5`} aria-labelledby="wallet-v2-title">
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="flex flex-wrap items-center gap-2"><h3 id="wallet-v2-title" className="text-base font-medium text-ink">Federation wallet</h3><TopicHelp topic={FEDERATION_HELP.wallet} /><span className="rounded-full bg-accent-soft px-2 py-0.5 text-xs font-medium text-accent-ink">Wallet v2</span></div>
          <div data-tour-figure className="min-w-0 sm:text-right"><p className={`text-xs ${muted}`}>Current wallet balance</p><p className="mt-1 break-all tabular text-xl font-medium text-ink">{tile(balance == null ? 'Awaiting balance' : asBitcoin(balance, 8))}</p>
            <p className={`mt-2 min-h-4 text-xs font-medium ${latest && latest.output_msat >= latest.input_msat ? 'text-ok-ink' : 'text-serious-ink'}`}>{content === 'ready' && latest && `Latest operation #${latest.index}: ${latest.output_msat >= latest.input_msat ? '+' : '−'}${asBitcoin(Math.abs(latest.output_msat - latest.input_msat), 8)}`}</p>
          </div>
        </div>
        <div className="mt-5 grid grid-cols-2 gap-3 border-t border-line pt-4">
          <div><p className={`text-xs ${muted}`}>Operations on this page</p><p className="mt-1 text-sm font-medium text-ink">{tile(ordered.length)}</p></div>
          <div><p className={`text-xs ${muted}`}>Latest operation block</p><p className="mt-1 text-sm font-medium text-ink">{tile(latest ? latest.created.toLocaleString() : '—')}</p></div>
        </div>
      </section>

      <div className="flex rounded-lg border border-line bg-surface-3 p-1 sm:hidden" role="group" aria-label="Wallet details view">
        {(['chart', 'operations'] as const).map((view) => <button key={view} type="button" aria-pressed={mobileView === view} onClick={() => setMobileView(view)} className={`flex-1 ${button} border ${mobileView === view ? TOGGLE_ON : TOGGLE_OFF}`}>{view === 'chart' ? 'Chart' : 'Operations'}</button>)}
      </div>

      {(content === 'loading' || observedAt || stale || balanceStale) && <p role="status" className={`min-h-4 text-xs ${muted}`}>
        {content === 'loading' ? '' : observedAt ? `History observed ${formatUtcDateTime(observedAt)}.` : 'Collecting wallet history.'}
        {stale && observedAt ? ' History collection is delayed; showing the last observation.' : ''}
        {balanceStale ? ` Balance collection is delayed${balanceObservedAt ? `; last observed ${formatUtcDateTime(balanceObservedAt)}` : ''}.` : ''}
      </p>}
      {alert && <div role="alert" className="rounded-lg border border-warn/30 bg-warn-soft p-4 text-sm text-warn-ink">{alert}</div>}

      <section data-tour={content === 'ready' ? 'wallet-history' : undefined} className={`${card} p-4 sm:block sm:p-6 ${mobileView === 'chart' ? 'block' : 'hidden'}`} aria-labelledby="wallet-chart-title">
        <div className="flex items-center gap-1.5"><h4 id="wallet-chart-title" className="text-base font-semibold text-ink">Balance history</h4><TopicHelp topic={FEDERATION_HELP.balanceHistory} /></div>
        <p className={`mt-1 text-xs ${muted}`}>Balance after each operation on this page.</p>
        {content === 'loading' ? <p className={`py-12 text-center text-sm ${muted}`}>Loading wallet history…</p> : content === 'unavailable' ? <p className={`py-12 text-center text-sm ${muted}`}>History is unavailable.</p> : content === 'empty' ? <p className={`py-12 text-center text-sm ${muted}`}>No on-chain operations recorded yet.</p> : <>
          <div data-tour-figure={figureFocus(balances, Math.max(...balances), { top: 38, height: 214, of: 320 })}><WalletV2ChainChart transactions={ordered} /></div>
          <div className={`flex flex-wrap gap-x-5 gap-y-2 text-xs ${muted}`}><span><span className="mr-2 inline-block h-2.5 w-2.5 rounded-full bg-ok" />Deposit merged</span><span><span className="mr-2 inline-block h-2.5 w-2.5 rounded-full bg-serious" />Withdrawal peeled</span></div>
        </>}
      </section>

      <section data-tour={content === 'ready' && visible.length ? 'wallet-operations' : undefined} className={`${card} p-4 sm:block sm:p-6 ${mobileView === 'operations' ? 'block' : 'hidden'}`} aria-labelledby="wallet-operations-title">
        <div className="flex flex-wrap items-center justify-between gap-3"><div><div className="flex items-center gap-1.5"><h4 id="wallet-operations-title" className="text-base font-semibold text-ink">Recent on-chain operations</h4><TopicHelp topic={FEDERATION_HELP.operations} /></div><p className={`mt-1 text-xs ${muted}`}>Select an operation for its details.</p></div><button type="button" onClick={() => setNewestFirst(!newestFirst)} className={`${button} border border-line text-ink-2 hover:bg-surface-3`}>{newestFirst ? 'Newest first ↓' : 'Oldest first ↑'}</button></div>
        <div className="mt-4 flex flex-wrap gap-2" role="group" aria-label="Filter operations">{(['all', 'deposits', 'withdrawals'] as const).map((item) => <button key={item} type="button" aria-pressed={filter === item} onClick={() => setFilter(item)} className={`${button} border ${filter === item ? TOGGLE_ON : TOGGLE_OFF}`}>{item === 'all' ? 'All' : item === 'deposits' ? 'Deposits' : 'Withdrawals'}</button>)}</div>
        <div data-tour-figure className="mt-4 space-y-2">{content === 'loading' ? <p className={`py-6 text-center text-sm ${muted}`}>Loading on-chain history…</p> : content === 'unavailable' ? <p className={`py-6 text-center text-sm ${muted}`}>History is unavailable.</p> : visible.length === 0 ? <p className={`py-6 text-center text-sm ${muted}`}>{ordered.length ? 'No operations match this filter.' : 'No on-chain operations recorded yet.'}</p> : visible.map((transaction) => <OperationCard key={`${transaction.index}-${transaction.txid}`} transaction={transaction} network={network} />)}</div>
        {pager && <div className="mt-4">{pager}</div>}
      </section>

    </div>
  );
}
