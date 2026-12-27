import { useCallback, useState } from 'react';
import { CursorPager } from '../../components/ui/CursorPager';
import { SearchInput } from '../../components/ui/SearchInput';
import { ErrorState, Skeleton } from '../../components/ui/States';
import { useCursorPages } from '../../hooks/useCursorPages';
import { useDebouncedValue } from '../../hooks/useDebouncedValue';
import { api } from '../../services/api';
import type { ActivitySourcePage } from '../../types/api';
import { errorMessage } from '../../utils/errors';
import { shortMiddle } from '../../utils/format';
import { MAX_SELECTED_FEDERATIONS } from './view';

const nextCursor = (page: ActivitySourcePage) => page.next_after;

interface FederationPickerProps {
  ids: string[];
  onChange: (ids: string[]) => void;
}

export function FederationPicker({ ids, onChange }: FederationPickerProps) {
  const [search, setSearch] = useState('');
  const settled = useDebouncedValue(search);
  const fetchPage = useCallback((after: string | undefined, signal: AbortSignal) =>
    api.getActivitySources(settled, after, signal), [settled]);
  const list = useCursorPages({ fetchPage, nextCursor, refreshMs: 60_000 });
  const toggle = (id: string) => onChange(ids.includes(id) ? ids.filter((item) => item !== id) : [...ids, id]);
  const atLimit = ids.length >= MAX_SELECTED_FEDERATIONS;

  return (
    <div className="space-y-2.5">
      <SearchInput
        label="Search public federations"
        placeholder="Search by name or ID"
        value={search}
        onChange={setSearch}
        onKeyDown={(event) => { if (event.key === 'Enter') event.preventDefault(); }}
      />
      {list.error && <ErrorState title="Could not load public federations" message={errorMessage(list.error.cause)} onRetry={list.restart} />}
      {list.page ? (
        <>
          {list.page.federations.length ? (
            <ul aria-label="Federation choices" className="divide-y divide-line rounded-lg border border-line">
              {list.page.federations.map(({ id, name, guardians }) => {
                const checked = ids.includes(id);
                return (
                  <li key={id} className="min-w-0">
                    <label className="flex min-h-9 items-center gap-2.5 px-2.5 py-1.5 text-sm text-ink hover:bg-surface-2 has-focus-visible:bg-surface-2">
                      <input
                        type="checkbox" className="size-4 shrink-0 accent-accent" checked={checked}
                        disabled={!checked && atLimit} onChange={() => toggle(id)}
                      />
                      <span className="min-w-0 flex-1 truncate" title={`${name ?? 'Federation'} (${id})`}>
                        {name || shortMiddle(id, 10, 6)}
                      </span>
                      <span className="shrink-0 text-xs text-ink-3 tabular">
                        {guardians}<span className="sr-only"> {guardians === 1 ? 'guardian' : 'guardians'}</span>
                      </span>
                    </label>
                  </li>
                );
              })}
            </ul>
          ) : <p className="text-sm text-ink-3">No federations match that search.</p>}
          <CursorPager page={list.pageNumber} hasNext={list.hasNext} loading={list.loadingPage} onPrevious={list.previous} onNext={list.next} label="Federation pages" />
        </>
      ) : !list.error && <div role="status" aria-label="Loading federations"><Skeleton className="h-14" /></div>}
      <p className="text-xs text-ink-3 tabular" aria-live="polite">
        {ids.length} selected{atLimit && ' · Selection limit reached'}
      </p>
    </div>
  );
}
