import { useState, type FormEvent } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';
import { Button } from '../../../components/ui/Button';
import { SearchInput } from '../../../components/ui/SearchInput';
import { useFederationSearch } from '../hooks/useFederationSearch';
import { headerSearchSeed, keepsFederationSearch } from '../lib/federationList';

/** Live-filters on Home; keeps off-Home edits local until submit and masks raw invites on detail pages */
export function FederationSearchBox({ className }: { className: string }) {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const { searchQuery, setSearchQuery, submitSearch, isInvite, resolveInvite, resolvedFederationId, isResolvingInvite } = useFederationSearch();
  const [draft, setDraft] = useState<{ pathname: string; value: string } | null>(null);

  const isHome = pathname === '/';
  const displayValue = isHome
    ? searchQuery
    : draft?.pathname === pathname
      ? draft.value
      : headerSearchSeed(pathname, searchQuery);
  const hidingInvite = !isHome && keepsFederationSearch(pathname) && isInvite && displayValue === '';

  const handleChange = (value: string) => {
    if (isHome) {
      setSearchQuery(value);
      return;
    }
    setDraft({ pathname, value });
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!displayValue.trim()) return;
    if (isHome) {
      if (isInvite && !resolvedFederationId && !isResolvingInvite) void resolveInvite();
      return;
    }
    submitSearch(displayValue);
    setDraft(null);
    navigate('/');
  };

  return (
    <form role="search" onSubmit={submit} className={className}>
      <div className="flex items-center gap-2">
        <SearchInput
          value={displayValue}
          onChange={handleChange}
          label="Search public federations by name, invite code or ID"
          clearLabel="Clear federation search"
          placeholder={hidingInvite ? 'Invite search preserved — search again' : 'Federation name, invite code or ID'}
          size="md"
          className="min-w-0 flex-1"
        />
        <Button type="submit" variant="secondary" size="md">
          Search
        </Button>
      </div>
    </form>
  );
}
