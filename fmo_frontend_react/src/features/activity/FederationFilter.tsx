import { useId, useLayoutEffect, useRef, useState, type FormEvent } from 'react';
import { Button } from '../../components/ui/Button';
import { Icon } from '../../components/ui/Icon';
import { Segmented } from '../../components/ui/Segmented';
import { TextInput } from '../../components/ui/TextInput';
import type { ActivityScope } from '../../types/api';
import { FederationPicker } from './FederationPicker';
import { guardianCount, MAX_GUARDIANS, SCOPES, type ActivityView } from './view';

type FederationFilters = Pick<ActivityView, 'scope' | 'ids' | 'minGuardians' | 'maxGuardians'>;

interface FederationFilterProps {
  view: ActivityView;
  matched?: number;
  onApply: (changes: FederationFilters) => void;
}

const SCOPE_OPTIONS = (Object.keys(SCOPES) as ActivityScope[]).map((value) => ({ value, label: SCOPES[value] }));
const FIELD_LABEL = 'flex min-w-0 flex-col gap-1.5 text-xs font-medium text-ink-2';
const PANEL_GAP = 8;
const VIEWPORT_GUTTER = 12;
const PREFERRED_PANEL_HEIGHT = 440;

function positionPopover(panel: HTMLDialogElement, trigger: HTMLButtonElement) {
  const { top, right, bottom } = trigger.getBoundingClientRect();
  const spaceBelow = window.innerHeight - bottom - PANEL_GAP - VIEWPORT_GUTTER;
  const spaceAbove = top - PANEL_GAP - VIEWPORT_GUTTER;
  const placeAbove = spaceBelow < Math.min(PREFERRED_PANEL_HEIGHT, spaceAbove);
  const rightEdge = Math.min(window.innerWidth - right, window.innerWidth - panel.offsetWidth - VIEWPORT_GUTTER);

  panel.style.setProperty('--federation-filter-top', placeAbove ? 'auto' : `${bottom + PANEL_GAP}px`);
  panel.style.setProperty('--federation-filter-bottom', placeAbove ? `${window.innerHeight - top + PANEL_GAP}px` : 'auto');
  panel.style.setProperty('--federation-filter-right', `${Math.max(VIEWPORT_GUTTER, rightEdge)}px`);
  panel.style.setProperty('--federation-filter-height', `${Math.max(0, placeAbove ? spaceAbove : spaceBelow)}px`);
}

export function FederationFilter({ view, matched, onApply }: FederationFilterProps) {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDialogElement>(null);
  const dialogId = useId();
  const titleId = useId();
  const errorId = useId();
  const [draft, setDraft] = useState<FederationFilters | null>(null);
  const [error, setError] = useState('');
  const isOpen = draft !== null;

  useLayoutEffect(() => {
    const panel = panelRef.current;
    const trigger = triggerRef.current;
    if (!isOpen || !panel || !trigger) return;

    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    panel.showModal();
    const updatePosition = () => positionPopover(panel, trigger);
    updatePosition();
    window.addEventListener('resize', updatePosition);

    return () => {
      window.removeEventListener('resize', updatePosition);
      document.body.style.overflow = previousOverflow;
      panel.close();
      trigger.focus();
    };
  }, [isOpen]);

  const open = () => {
    const { scope, ids, minGuardians, maxGuardians } = view;
    setError('');
    setDraft({ scope, ids, minGuardians, maxGuardians });
  };
  const dismiss = () => setDraft(null);
  const changeDraft = (change: Partial<FederationFilters>) => {
    setError('');
    setDraft((current) => current && { ...current, ...change });
  };
  const apply = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!draft) return;
    const minGuardians = guardianCount(draft.minGuardians);
    const maxGuardians = guardianCount(draft.maxGuardians);
    if (minGuardians && maxGuardians && Number(minGuardians) > Number(maxGuardians)) {
      setError('Enter a minimum guardian count at or below the maximum.');
      return;
    }
    onApply({
      scope: draft.scope,
      ids: draft.scope === 'selected' ? draft.ids : [],
      minGuardians,
      maxGuardians,
    });
    dismiss();
  };

  const scopeLabel = SCOPES[view.scope];
  const summary = view.scope === 'selected'
    ? `${scopeLabel} · ${view.ids.length} selected`
    : matched === undefined ? scopeLabel : `${scopeLabel} · ${matched}`;

  return (
    <>
      <Button
        ref={triggerRef}
        className="w-full min-w-0 justify-between text-ink sm:min-w-45"
        aria-label={`Public federations, ${summary}`}
        aria-haspopup="dialog"
        aria-expanded={isOpen}
        aria-controls={isOpen ? dialogId : undefined}
        onClick={open}
      >
        <span className="truncate">{summary}</span>
        <Icon name="chevronDown" className="size-3.5 text-ink-3" />
      </Button>
      {draft && (
        <dialog
          ref={panelRef}
          id={dialogId}
          aria-labelledby={titleId}
          onCancel={(event) => { event.preventDefault(); dismiss(); }}
          onClick={(event) => { if (event.target === event.currentTarget) dismiss(); }}
          className="fixed inset-auto inset-x-0 bottom-0 m-0 max-h-[85dvh] w-full max-w-none overflow-hidden rounded-t-2xl border border-line bg-surface p-0 text-ink shadow-xl backdrop:bg-black/45 sm:inset-x-auto sm:right-[var(--federation-filter-right)] sm:top-[var(--federation-filter-top)] sm:bottom-[var(--federation-filter-bottom)] sm:max-h-[min(36rem,var(--federation-filter-height))] sm:w-96 sm:rounded-xl sm:backdrop:bg-transparent"
        >
          <form onSubmit={apply} className="flex max-h-[inherit] flex-col">
            <div className="mx-auto mt-2 h-1 w-8 shrink-0 rounded-full bg-line-strong sm:hidden" aria-hidden="true" />
            <div className="flex shrink-0 items-center justify-between gap-2 px-4 pt-3">
              <h2 id={titleId} className="sr-only">Public federation filters</h2>
              <Segmented label="Public federation scope" options={SCOPE_OPTIONS} value={draft.scope} onChange={(scope) => changeDraft({ scope })} />
              <Button variant="ghost" icon="close" aria-label="Close public federation filters" onClick={dismiss} />
            </div>
            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto overscroll-contain px-4 pt-3 pb-4">
              <div className="grid grid-cols-2 gap-3">
                <label className={FIELD_LABEL}>
                  Min guardians
                  <TextInput
                    type="number" min={1} max={MAX_GUARDIANS} placeholder="Any" value={draft.minGuardians}
                    aria-invalid={error ? true : undefined} aria-describedby={error ? errorId : undefined}
                    onChange={(event) => changeDraft({ minGuardians: event.target.value })}
                  />
                </label>
                <label className={FIELD_LABEL}>
                  Max guardians
                  <TextInput
                    type="number" min={1} max={MAX_GUARDIANS} placeholder="Any" value={draft.maxGuardians}
                    aria-invalid={error ? true : undefined} aria-describedby={error ? errorId : undefined}
                    onChange={(event) => changeDraft({ maxGuardians: event.target.value })}
                  />
                </label>
              </div>
              {error && <p id={errorId} role="alert" className="text-xs text-crit-ink">{error}</p>}
              {draft.scope === 'selected' && <FederationPicker ids={draft.ids} onChange={(ids) => changeDraft({ ids })} />}
            </div>
            <div className="flex shrink-0 items-center gap-3 border-t border-line px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))]">
              {draft.scope === 'selected' && (
                <Button variant="ghost" disabled={!draft.ids.length} onClick={() => changeDraft({ ids: [] })}>
                  Clear selection
                </Button>
              )}
              <Button className="ml-auto" variant="primary" type="submit">Apply</Button>
            </div>
          </form>
        </dialog>
      )}
    </>
  );
}
