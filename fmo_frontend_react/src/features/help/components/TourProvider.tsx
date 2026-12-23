import { lazy, Suspense, type ReactNode } from 'react';
import { Button } from '../../../components/ui/Button';
import { ErrorBoundary } from '../../../components/ui/ErrorBoundary';
import { TourContext, useTourState } from '../hooks/useTour';
import { TourPrompt } from './TourPrompt';

const TourOverlay = lazy(() => import('./TourOverlay').then((module) => ({ default: module.TourOverlay })));

function TourLoadError({ onClose }: { onClose: () => void }) {
  return (
    <div role="alert" className="fixed right-3 bottom-3 z-40 flex max-w-[calc(100vw-1.5rem)] items-center gap-3 rounded-xl border border-line-strong bg-surface p-3 text-sm text-ink-2 shadow-xl sm:right-4 sm:bottom-4">
      The tour could not be loaded. Check your connection, then reload the page.
      <Button variant="primary" onClick={() => window.location.reload()}>Reload page</Button>
      <Button variant="ghost" onClick={onClose}>Close</Button>
    </div>
  );
}

/** Holds the tour's state for the top bar and loads the tour's code only when a tour starts */
export function TourProvider({ children }: { children: ReactNode }) {
  const controls = useTourState();
  return (
    <TourContext value={controls}>
      {children}
      {controls.active && controls.tour && (
        <ErrorBoundary fallback={<TourLoadError onClose={controls.end} />}>
          <Suspense fallback={null}>
            <TourOverlay tour={controls.tour} onClose={controls.end} />
          </Suspense>
        </ErrorBoundary>
      )}
      <TourPrompt />
    </TourContext>
  );
}
