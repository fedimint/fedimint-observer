import type { ReactNode } from 'react';
import { FederationSearchContext, useFederationSearchState } from '../hooks/useFederationSearch';

export function FederationSearchProvider({ children }: { children: ReactNode }) {
  return <FederationSearchContext value={useFederationSearchState()}>{children}</FederationSearchContext>;
}
