import type { FormEvent } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';
import { SearchInput } from '../../../components/ui/SearchInput';
import { useFederationSearch } from '../hooks/useFederationSearch';

/** Filters the federation list while typing; on any other page, Enter opens the list with the matches */
export function FederationSearchBox({ className }: { className: string }) {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const { searchQuery, setSearchQuery, isInvite, resolveInvite, resolvedFederationId, isResolvingInvite } = useFederationSearch();

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!searchQuery.trim()) return;
    if (isInvite && !resolvedFederationId && !isResolvingInvite) void resolveInvite();
    if (pathname !== '/') navigate('/');
  };

  return (
    <form role="search" onSubmit={submit} className={className}>
      <SearchInput
        value={searchQuery}
        onChange={setSearchQuery}
        label="Search public federations by name, invite code or ID"
        clearLabel="Clear federation search"
        placeholder="Federation name, invite code or ID"
        size="md"
      />
    </form>
  );
}
