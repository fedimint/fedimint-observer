import { createContext, useCallback, useContext, useEffect, useState } from 'react';
import { useLocation } from 'react-router-dom';
import { readStorage, writeStorage } from '../../../utils/storage';
import { TOUR_PROMPT_KEY, tourForPath, type TourId } from '../lib/tourRoutes';

export interface TourControls {
  tour: TourId | null;
  active: boolean;
  promptVisible: boolean;
  start: () => void;
  end: () => void;
  dismissPrompt: () => void;
}

export const TourContext = createContext<TourControls | null>(null);

export function useTour(): TourControls {
  const controls = useContext(TourContext);
  if (!controls) throw new Error('useTour must be used within a TourProvider');
  return controls;
}

/** The tour of the current page: started only by the visitor, ended by leaving the page, and offered once per browser */
export function useTourState(): TourControls {
  const { pathname } = useLocation();
  const tour = tourForPath(pathname);
  const [startedOn, setStartedOn] = useState<string | null>(null);
  const [prompted, setPrompted] = useState(() => readStorage(TOUR_PROMPT_KEY) !== null);

  useEffect(() => setStartedOn(null), [pathname]);

  const dismissPrompt = useCallback(() => {
    setPrompted(true);
    writeStorage(TOUR_PROMPT_KEY, '1');
  }, []);
  const start = useCallback(() => {
    dismissPrompt();
    setStartedOn(pathname);
  }, [dismissPrompt, pathname]);
  const end = useCallback(() => setStartedOn(null), []);

  const active = tour !== null && startedOn === pathname;
  return { tour, active, promptVisible: tour !== null && !prompted && !active, start, end, dismissPrompt };
}
