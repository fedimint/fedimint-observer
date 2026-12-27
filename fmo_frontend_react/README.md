# Fedimint Observer frontend

React + TypeScript + Vite frontend of https://observer.fedimint.org.

## Development

Requires Node.js `>=22.12` for `npm test` (`--experimental-strip-types`, matching CI; Vite builds also work on `^20.19`). The Nix dev shell does not include Node.

```bash
npm ci
# Without VITE_FMO_API_BASE_URL the frontend uses the production API
VITE_FMO_API_BASE_URL=http://127.0.0.1:3000 npm run dev
```

Run the backend with `just run` from the repository root. It serves the API at
`/federations`, `/config` and `/nostr` directly; the `/api` prefix only exists
behind Nginx.

### Manifold data

The Manifold pages (Guardian directory, operator profiles, FLIP providers)
read `/manifold/*`, which the backend serves from advertisements its collector
verified and stored from Nostr relays (`fmo_core/src/manifold/`). Seats come
only from federations' verified `fedi:fman_seat_bindings`.

## Code layout

```
src/
  pages/          one thin component per route: reads the URL, calls feature hooks, composes components
  features/<x>/   everything for one part of the site
    components/   its components
    hooks/        its data loading and view state
    lib/          pure functions and constants, no React: unit-tested under `scripts/test-*.mjs`
  components/ui/  building blocks with no domain knowledge (Panel, Tabs, FilterChips, Modal, …)
  components/layout/  the app shell (top bar with the federation search, phone menu)
  hooks/          shared hooks: useApiResource (one request tied to a component), useCursorPages (cursor-paged lists with auto-refresh), useTheme
  services/ types/ utils/   API client, API types, formatting and other helpers shared by features
```

Features are `help` (the "i" beside each figure and the page tours, see "Help
and tours"), `federations` (the home list), `federation` (a federation's layout
and tabs), `guardians`, `reliability`, `gateways` (Lightning v1),
`gateways-v2`, `wallet-v2`, `nostr`, and `manifold`. A feature may use
`components/ui`, `hooks` and `utils`, and another feature's components
(the federation page embeds the wallet-v2 panel); `components/ui` never imports
from a feature.

Import modules by their file path; there are no `index.ts` barrels, which keeps
lazy-loaded pages and charts in their own chunks. A file that exports a
component exports only components (Fast Refresh); constants and helpers belong
in a `lib/` or `utils/` file.

## Paged lists

Lists load one page at a time from the backend: `useCursorPages` asks for
page 1 (refreshed each minute) and, on Next, for the page after the last
cursor; another query or page size starts again at page 1. `CursorPager`
shows previous/next and "Rows per page" (`PAGE_SIZES`, sent as `limit`), which
`usePageSize` remembers per list in this browser. Search, filters and order
are query parameters the backend applies, never filtering in the browser, and
searches are sent once typing pauses (`useDebouncedValue`).

## Help and tours

Every figure, column heading and panel title has an "i" that explains it, and
the home, federation and gateway pages have a tour ("Take a tour" in the top
bar). Both show the same text, which lives in `src/features/help/lib/`: one
`HelpTopic` (title, paragraphs, an optional legend and an optional
fedimint.org link) per figure, grouped in `homeTopics.ts`,
`federationTopics.ts`, `guardianTopics.ts` and `gatewayTopics.ts`.

- A new figure gets a topic and `<TopicHelp topic={…} />` beside its label.
  `Kpi` brings its own "i": pass it `help={<TopicBody topic={…} />}`, since a
  `TopicHelp` there would nest one "i" in another.
  Inside a link or a button, where an "i" cannot go, put it on the panel title
  with the figure as a legend row (`termOf`).
- Topics are static text and render as text. Never build one from API data;
  what the page knows right now (counts, a status) goes in `TopicHelp`'s
  children. Leave out anything that tells people to hover.
- A tour step is a topic and a `data-tour` name in `lib/tours.ts`. Put that
  name on the element only while it shows data (a measured zero counts), since a
  step whose element is absent is skipped and a list's step points at the first
  row that has it. `lib/tourRoutes.ts` says which pages have a tour.
- In a card with a heading above its chart, table or list, put
  `data-tour-figure` on that figure. The tour points at it when the screen is
  too short to show the whole card and the step card together. When even the
  figure does not fit, it shows the top, or the part a number from 0 (top) to 1
  (bottom) names: give a chart `figureFocus()`, so that part holds measured data
  and not just gridlines.
- The step card goes beside an element that leaves it room and below any other,
  and never covers the spotlight: what does not fit is left out of the spotlight.
  `lib/tourGeometry.ts` holds these rules, without the DOM.
- `scripts/test-tour-anchors.mjs` checks the rendered markup, not what a browser
  shows. After changing the tour, a popover or a step's element, walk through
  the tour in a browser too, also on a short phone screen (375×320).
- Whether the first-visit offer was answered is one `localStorage` flag
  (`tourPromptDismissed`). Neither the help nor the tour sends a request, apart
  from loading the tour's own code when a tour starts.

## API errors

Every request goes through `request()` in `src/services/http.ts`, never `fetch`
directly. A failure rejects with an `ApiError` whose `kind` is `network`,
`timeout`, `http` or `invalid_response`, and whose message is fit to show: the
backend's `{ "error": … }` message when it sent one, otherwise a fixed message
for the status. Response bodies that are not that JSON (proxy pages, plain text)
are never shown. Server faults (5xx) append the response's `x-request-id` as
`(ref N)`, which finds the request in the backend's logs. A request its caller
cancels rejects with the caller's abort, as `fetch` does, and every request has a
time limit (`DEFAULT_TIMEOUT_MS`).

Pages say what failed and add the reason: `Could not load the UTXOs:
${errorMessage(err)}`. `isRetryable(err)` tells whether offering Try again makes
sense: a request the server rejected (4xx) fails the same way again, except
408 and 429, which are worth retrying later.

## Checks

```bash
npm run lint
npm run build   # type-checks with `tsc -b`, then bundles into dist/
npm test        # runs all scripts/test-*.mjs unit tests
```

To filter by test name, run Node directly with the option before the file glob,
`node --experimental-strip-types --test --test-name-pattern="..." "scripts/test-*.mjs"`,
or run one file with `node --experimental-strip-types --test scripts/<file>.mjs`.

The API types in `src/types/api.ts` mirror the backend's `fmo_api_types` crate
by hand; keep them in sync when an endpoint changes.

## Nix build

`nix build .#fmo_frontend_react_default` builds against
`http://localhost:3000/api`; deployments pass their absolute public API URL to
`fmo_frontend_react` so `llms.txt` contains absolute links (see the root README).
After changing `package-lock.json`, update `npmDepsHash` in
`flake.nix`: `nix run nixpkgs#prefetch-npm-deps -- fmo_frontend_react/package-lock.json`.
