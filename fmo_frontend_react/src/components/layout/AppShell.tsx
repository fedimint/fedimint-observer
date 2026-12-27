import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { Link, NavLink, useLocation } from 'react-router-dom';
import { useAdminSession } from '../../features/admin/useAdminSession';
import { FederationSearchBox } from '../../features/federations/components/FederationSearchBox';
import { useTour } from '../../features/help/hooks/useTour';
import type { Theme } from '../../hooks/useTheme';
import { Icon, type IconName } from '../ui/Icon';

interface NavItem {
  to: string;
  label: string;
  icon: IconName;
  end?: boolean;
  preview?: boolean;
}

const EXPLORE: (NavItem & { shortLabel: string })[] = [
  { to: '/', label: 'Public federations', shortLabel: 'Federations', icon: 'federations', end: true },
  { to: '/activity', label: 'Public federation activity', shortLabel: 'Activity', icon: 'signal' },
  { to: '/nostr', label: 'Nostr announcements', shortLabel: 'Nostr', icon: 'nostr' },
];

const MANIFOLD: (NavItem & { description: string })[] = [
  { to: '/manifold/guardians', label: 'Guardian directory', description: 'Guardians available to operate federation seats', icon: 'directory' },
  { to: '/manifold/flip', label: 'FLIP providers', description: 'Liquidity providers announced on Nostr', icon: 'liquidity', preview: true },
];

const NAV_GROUPS: { label: string; items: NavItem[] }[] = [
  { label: 'Explore', items: EXPLORE },
  { label: 'Manifold', items: MANIFOLD },
];

const barItem = 'flex h-8 items-center rounded-lg px-2.5 text-sm font-medium whitespace-nowrap transition-colors';
const iconButton = 'inline-flex size-8 items-center justify-center rounded-lg text-ink-3 hover:bg-surface-2 hover:text-ink';

function linkTone(isActive: boolean) {
  return isActive ? 'bg-surface-3 font-medium text-ink' : 'text-ink-2 hover:bg-surface-2 hover:text-ink';
}

function PreviewTag() {
  return <span className="font-mono text-xs font-normal text-manifold-ink">Preview</span>;
}

/** Manifold's pages behind one button; a choice, Escape, or a click or focus elsewhere closes it */
function ManifoldMenu() {
  const { pathname } = useLocation();
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLLIElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panelId = useId();
  const isActive = MANIFOLD.some((item) => pathname.startsWith(item.to));

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    const { signal } = controller;
    const closeFromOutside = (event: Event) => {
      if (!menu.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener('pointerdown', closeFromOutside, { signal });
    document.addEventListener('focusin', closeFromOutside, { signal });
    document.addEventListener('keydown', (event) => {
      if (event.key !== 'Escape') return;
      setOpen(false);
      button.current?.focus();
    }, { signal });
    return () => controller.abort();
  }, [open]);

  return (
    <li ref={menu} className="relative">
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        aria-current={isActive ? 'true' : undefined}
        onClick={() => setOpen((was) => !was)}
        className={`${barItem} gap-1 pr-2 ${linkTone(isActive)}`}
      >
        Manifold
        <Icon name="chevronDown" className={`size-4 text-ink-3 transition-transform ${open ? 'rotate-180' : ''}`} />
      </button>
      {open && (
        <ul id={panelId} className="absolute top-full left-0 mt-2 w-80 rounded-xl border border-line-strong bg-surface p-1.5 shadow-xl">
          {MANIFOLD.map((item) => (
            <li key={item.to}>
              <NavLink
                to={item.to}
                onClick={() => setOpen(false)}
                className={({ isActive }) => `block rounded-lg px-2.5 py-2 transition-colors ${linkTone(isActive)}`}
              >
                <span className="flex items-center justify-between gap-2 text-sm font-medium text-ink">
                  {item.label}
                  {item.preview && <PreviewTag />}
                </span>
                <span className="mt-0.5 block text-xs font-normal text-ink-3">{item.description}</span>
              </NavLink>
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

function TopNav() {
  return (
    <nav aria-label="Main" className="hidden lg:block">
      <ul className="flex items-center gap-1">
        {EXPLORE.map((item) => (
          <li key={item.to}>
            <NavLink to={item.to} end={item.end} className={({ isActive }) => `${barItem} ${linkTone(isActive)}`}>
              {item.shortLabel}
            </NavLink>
          </li>
        ))}
        <ManifoldMenu />
      </ul>
    </nav>
  );
}

function MenuNav({ onNavigate }: { onNavigate: () => void }) {
  return (
    <nav aria-label="Main" className="flex-1 space-y-6 overflow-y-auto px-3 py-4 scrollbar-thin">
      {NAV_GROUPS.map((group) => (
        <div key={group.label}>
          <div className="meta-label mb-2 px-2">{group.label}</div>
          <ul className="space-y-0.5">
            {group.items.map((item) => (
              <li key={item.to}>
                <NavLink
                  to={item.to}
                  end={item.end}
                  onClick={onNavigate}
                  className={({ isActive }) => `group flex h-8 items-center gap-2.5 rounded-lg px-2 text-sm transition-colors ${linkTone(isActive)} ${isActive ? 'shadow-[inset_2px_0_0_var(--fmo-accent)]' : ''}`}
                >
                  <Icon name={item.icon} className="size-4 text-ink-3 group-hover:text-ink-2" />
                  <span className="truncate">{item.label}</span>
                  {item.preview && <span className="ml-auto"><PreviewTag /></span>}
                </NavLink>
              </li>
            ))}
          </ul>
        </div>
      ))}
    </nav>
  );
}

const THEME_LABEL: Record<Theme, string> = { light: 'Light', dark: 'Dark', auto: 'System' };
const THEME_ICON: Record<Theme, IconName> = { light: 'sun', dark: 'moon', auto: 'monitor' };

function ThemeButton({ theme, onToggleTheme, showLabel = false }: { theme: Theme; onToggleTheme: () => void; showLabel?: boolean }) {
  return (
    <button
      type="button"
      onClick={onToggleTheme}
      title={showLabel ? undefined : `Theme: ${THEME_LABEL[theme]}`}
      aria-label={`Theme: ${THEME_LABEL[theme]}. Switch theme`}
      className={showLabel
        ? 'inline-flex h-8 flex-1 items-center gap-2 rounded-lg px-2 text-xs text-ink-2 hover:bg-surface-2 hover:text-ink'
        : iconButton}
    >
      <Icon name={THEME_ICON[theme]} className="size-4" />
      {showLabel && THEME_LABEL[theme]}
    </button>
  );
}

function TourButton({ onStart, inMenu = false }: { onStart: () => void; inMenu?: boolean }) {
  return (
    <button
      type="button"
      data-tour-entry={inMenu ? undefined : ''}
      onClick={onStart}
      title={inMenu ? undefined : 'Take a tour of this page'}
      className={inMenu
        ? 'flex h-8 w-full items-center gap-2.5 rounded-lg px-2 text-sm text-ink-2 hover:bg-surface-2 hover:text-ink'
        : 'inline-flex h-8 items-center gap-1.5 rounded-lg px-2 text-sm font-medium whitespace-nowrap text-ink-2 hover:bg-surface-2 hover:text-ink'}
    >
      <Icon name="compass" className={inMenu ? 'size-4 text-ink-3' : 'size-4'} />
      <span className={inMenu ? undefined : 'sr-only xl:not-sr-only'}>Take a tour</span>
    </button>
  );
}

function AdminLink() {
  const { admin } = useAdminSession();
  const label = admin ? `Admin, signed in as ${admin.session.role}` : 'Admin sign-in';
  return (
    <NavLink to="/admin" title={label} aria-label={label} className={`relative ${iconButton}`}>
      <Icon name="key" className="size-4" />
      {admin && <span className="absolute top-1 right-1 size-2 rounded-full bg-ok ring-2 ring-surface" />}
    </NavLink>
  );
}

function SourceLink() {
  return (
    <a
      href="https://github.com/fedimint/fedimint-observer"
      target="_blank"
      rel="noreferrer"
      aria-label="Fedimint Observer source on GitHub"
      className={iconButton}
    >
      <Icon name="github" className="size-4" />
    </a>
  );
}

function Brand() {
  return (
    <Link to="/" className="flex shrink-0 items-center gap-2.5">
      <img src="/fedimint.png" width="128" height="125" className="h-7 w-auto lg:h-8.5" alt="" />
      <span className="leading-tight whitespace-nowrap">
        <span className="block text-sm font-semibold text-ink lg:text-base lg:leading-tight">Fedimint Observer</span>
        <span className="block text-xs text-ink-3">Public federation monitor</span>
      </span>
    </Link>
  );
}

interface AppShellProps {
  theme: Theme;
  onToggleTheme: () => void;
  children: ReactNode;
}

/** Sticky top bar lined up with the page content, so screenshots carry the brand; below `lg` its links move into a menu and its search into the home page */
export function AppShell({ theme, onToggleTheme, children }: AppShellProps) {
  const { pathname } = useLocation();
  const { tour, start } = useTour();
  const [menuOpen, setMenuOpen] = useState(false);
  const menuButton = useRef<HTMLButtonElement>(null);
  const drawer = useRef<HTMLDivElement>(null);

  useEffect(() => setMenuOpen(false), [pathname]);
  useEffect(() => {
    if (!menuOpen) return;
    drawer.current?.querySelector<HTMLElement>('a, button')?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setMenuOpen(false);
        menuButton.current?.focus();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [menuOpen]);

  return (
    <div className="min-h-screen bg-canvas">
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-[60] focus:rounded-lg focus:bg-surface focus:px-3 focus:py-2 focus:text-sm">
        Skip to content
      </a>


      <header className="sticky top-0 z-30 h-14 border-b border-line bg-surface/95 backdrop-blur lg:h-16">
        <div className="mx-auto flex size-full max-w-[1920px] items-center justify-between gap-4 px-4 sm:px-6 lg:px-8 xl:gap-8">
          <Brand />
          <TopNav />
          <FederationSearchBox className="ml-auto hidden max-w-xl flex-1 lg:block [&_input]:bg-surface-2" />
          <div className="hidden items-center gap-1 lg:flex">
            {tour && <TourButton onStart={start} />}
            <AdminLink />
            <ThemeButton theme={theme} onToggleTheme={onToggleTheme} />
            <SourceLink />
          </div>
          <button
            ref={menuButton}
            type="button"
            data-tour-entry=""
            onClick={() => setMenuOpen((open) => !open)}
            aria-expanded={menuOpen}
            aria-controls="mobile-navigation"
            aria-label={menuOpen ? 'Close navigation' : 'Open navigation'}
            className="inline-flex size-9 items-center justify-center rounded-lg text-ink-2 hover:bg-surface-3 lg:hidden"
          >
            <Icon name={menuOpen ? 'close' : 'menu'} className="size-5" />
          </button>
        </div>
      </header>
      {menuOpen && (
        <div className="fixed inset-0 top-14 z-30 lg:hidden" role="presentation" onMouseDown={() => setMenuOpen(false)}>
          <div className="absolute inset-0 bg-black/40" />

          <div
            id="mobile-navigation"
            ref={drawer}
            onMouseDown={(event) => event.stopPropagation()}
            className="absolute top-2 right-4 sm:right-6 flex max-h-[calc(100%-1rem)] w-72 max-w-[calc(100vw-2rem)] origin-top-right flex-col overflow-hidden rounded-xl border border-line bg-surface shadow-xl"
          >
            <MenuNav onNavigate={() => setMenuOpen(false)} />
            <div className="space-y-1 border-t border-line px-3 py-3">
              {tour && <TourButton inMenu onStart={() => { setMenuOpen(false); start(); }} />}
              <div className="flex items-center gap-1">
                <ThemeButton theme={theme} onToggleTheme={onToggleTheme} showLabel />
                <AdminLink />
                <SourceLink />
              </div>
            </div>
          </div>
        </div>
      )}

      <main id="main" tabIndex={-1} className="mx-auto w-full max-w-[1920px] px-4 pt-6 pb-12 outline-none sm:px-6 sm:pt-8 lg:px-8">
        {children}
      </main>
    </div>
  );
}
