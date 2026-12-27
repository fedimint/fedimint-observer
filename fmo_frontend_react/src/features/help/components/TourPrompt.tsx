import { Button } from '../../../components/ui/Button';
import { Icon } from '../../../components/ui/Icon';
import { useTour } from '../hooks/useTour';

/** A first visit's one offer of the tour; it never starts the tour and never returns once answered */
export function TourPrompt() {
  const { promptVisible, start, dismissPrompt } = useTour();
  if (!promptVisible) return null;

  return (
    <aside
      aria-label="Tour of this page"
      className="fmo-section-enter fixed right-3 bottom-3 z-40 w-80 max-w-[calc(100vw-1.5rem)] rounded-xl border border-line-strong bg-surface p-4 shadow-xl sm:right-4 sm:bottom-4"
    >
      <div className="flex items-start gap-2.5">
        <Icon name="compass" className="mt-0.5 size-4 text-accent" />
        <div className="min-w-0 flex-1">
          <p className="text-sm font-medium text-ink">New to Fedimint Observer?</p>
          <p className="mt-1 text-xs leading-relaxed text-ink-2">A one-minute tour of what the figures on this page mean.</p>
          <div className="mt-3 flex items-center gap-2">
            <Button variant="primary" onClick={start}>Take the tour</Button>
            <Button variant="ghost" onClick={dismissPrompt}>Not now</Button>
          </div>
        </div>
        <button
          type="button"
          onClick={dismissPrompt}
          aria-label="Dismiss the tour offer"
          className="-mt-1 -mr-1 inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-ink-3 hover:bg-surface-3 hover:text-ink"
        >
          <Icon name="close" className="size-4" />
        </button>
      </div>
    </aside>
  );
}
