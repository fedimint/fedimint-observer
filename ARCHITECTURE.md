# Architecture

Fedimint Observer watches Fedimint federations and serves what it sees over an
HTTP API and a React frontend. This document is for contributors: how the code
is laid out, how data moves through it, and where new code belongs.

## Workspace

| Crate | Role |
|---|---|
| `fmo_core` | The module-agnostic backend: collection, processing, storage, recommendations and the HTTP API |
| `fmo_modules/fmo_module_*` | One crate per Fedimint module (mint, wallet, ln and their v2 versions). Each one decodes its module's items, derives its own tables and serves its own endpoints |
| `fmo_server` | The default build: `FedimintObserver::builder().with_module(..)` for every module |
| `fmo_api_types` | Types of the JSON API. The frontend mirrors them by hand in `fmo_frontend_react/src/types/api.ts` |
| `fmo_frontend_react` | The web frontend |

## Layers of `fmo_core`

```
     guardians   mempool   Nostr, Manifold relays   data sources
         │          │                 │                   │
   ┌─────▼──────────▼─────────────────▼───────────────────▼─────┐
   │ Collection   federation/ingest.rs   guardians.rs           │
   │              metadata.rs            custody.rs (samples)   │
   │              recommend/ (sync)      manifold/ (collector)  │
   │              source/ (data sources: pulled or pushed)      │
   └────────────┬───────────────────────────────────────────────┘
                │ writes through
   ┌────────────▼───────────────────────────────────────────────┐
   │ Storage      store/ (schema, rows, db, observations)       │
   └────────────┬───────────────────────────▲───────────────────┘
                │ stored sessions           │ module tables, read models
   ┌────────────▼───────────────────────────┴───────────────────┐
   │ Processing   federation/projector.rs + each module's       │
   │              process_* (fmo_modules), custody.rs           │
   └────────────────────────────────────────────────────────────┘
                                │ read by
   ┌────────────────────────────▼───────────────────────────────┐
   │ Presentation api.rs → federation/mod.rs, summary.rs,       │
   │              list.rs, activity.rs, session.rs,             │
   │              transaction.rs, config/, recommend/,          │
   │              manifold/, link_preview.rs, source/api.rs,    │
   │              modules' routes                               │
   └────────────────────────────────────────────────────────────┘
```

| Layer | Files | What it does |
|---|---|---|
| Collection | `federation/ingest.rs` | Fetches every observed federation's signed sessions from its guardians and stores each one, with core's rows of its items, in one transaction. Also fetches block times and runs admin backfills |
| | `federation/guardians.rs` | Polls guardian health, backs off for offline federations, deletes old samples |
| | `federation/metadata.rs` | Refreshes each federation's consensus metadata and override document every 5 minutes |
| | `federation/custody.rs` | Samples the bitcoin held by active federations every hour |
| | `manifold/` | Syncs Manifold guardian advertisements and credentials from relays and verifies them |
| | `source/` | Observations from data sources other than the guardians (see below) |
| Processing | `federation/projector.rs` | One projector per module and federation. It runs the module's `process_*` over stored sessions in batches, moving the module's cursor in the same transaction. It also rebuilds read models after reprocessing |
| | `federation/custody.rs` | Estimates past days of custody history from the wallet ledger |
| Storage | `store/schema.rs` | Core migrations, module schemas and migrations, materialized-view refresh |
| | `store/rows.rs` | Writers of core's rows of session items, shared by ingest and projectors |
| | `store/db.rs`, `store/observations.rs` | Row types of `federations` and `sessions`; last-known-good per-federation snapshots |
| Administration | `admin/` | Who may change what the observer does: authenticates admin requests (bearer token, or a NIP-98 event signed by an owner's or delegate's Nostr key), stores delegated access, records every admin action, and serves `/admin/*` |
| Recommendations | `recommend/` | Nostr federation announcements and ratings: relay sync, storage, publishing, routes |
| Presentation | `api.rs` | Assembles every layer's routes and the shared middleware (`http.rs`) |
| | `federation/mod.rs`, `summary.rs`, `list.rs`, `activity.rs`, `session.rs`, `transaction.rs`, `meta.rs`, `guardians/history.rs` | `/federations/*` handlers, each next to the read queries it serves |
| | `manifold/api.rs`, `manifold/directory.rs` | `/manifold/*`: the Manifold guardian directory |
| | `link_preview.rs` | Open Graph figures for shared links, refreshed in the background |
| | `config/` | The stable `/config/*` inspector for any federation, by invite code |
| | `source/api.rs` | `PUT /sources/...` for pushes and `GET /federations/:id/sources` for public observations |
| Wiring | `federation/observer.rs`, `lib.rs` | Pools, guardian and mempool clients, guardian endpoint announcements, the task group, the registry of observed federations; startup |

Shared infrastructure sits beside the layers. `module.rs` defines the module
interface. `runtime.rs` holds deployment limits and the worker lock.
`task.rs` supervises background tasks, `work.rs` delivers database work
notifications, and `error.rs` defines the error types. `guardian_api.rs` and
`federation/api_clients.rs` share guardian API clients, `public_http.rs` and
`public_address.rs` keep outbound requests on public addresses, and
`pagination.rs` pages lists.

### Rules between layers

- **Collectors write; requests read.** A collector stores raw or
  last-known-good data, and requests serve what was stored, so a slow or
  offline guardian doesn't slow down pages. Few endpoints need live answers:
  `/config/*` inspects federations that aren't observed, and an observed
  federation's `/meta` and the wallet's `/utxos` comparison ask guardians on
  request. Each of these goes through a cache with a deadline and a bounded
  budget. New endpoints should read stored data unless live data is the
  point.
- **Writes of shared tables go through `store/`.** Core's session rows are
  written only by `store/rows.rs`, so ingest and projectors can't drift apart.
- **Requests never aggregate full history.** Totals, activity and session
  times come from read models (`federation_totals`, `federation_daily_activity`,
  `session_times`, `guardian_health_hourly`, `observer_daily_custody`). These are kept current by
  triggers, or in the transaction that stores a session. If a new endpoint
  needs an aggregate, add a read model instead of a scan.
- **Modules and data sources reach core only through `Services`**
  (`module.rs`), never through `FederationObserver` internals.

## Data sources

Fedimint modules see only what the guardians agreed on. Everything observed
from the outside comes in as a **data source**: an external observability
service, a directory or a probe network (`fmo_core/src/source`). A source
declares up front the kinds of observation it produces. Each kind has a size
limit, a retention period, and a public or private setting. Core keeps the
newest observation of each kind per federation in `source_observations`.

- **Pull:** a source compiled into the build implements `ObservationSource`.
  Its supervised `task()` writes through the `ObservationSink` it is given.
  It is added with `FedimintObserver::builder().with_source(..)`.
- **Push:** a service outside the build sends
  `PUT /sources/:source/federations/:federation_id/:kind` with
  `{"observed_at", "data"}` and its bearer token. Push sources are declared in
  the `FO_SOURCES_FILE` JSON document, and each source's token is read from
  `FO_SOURCE_TOKEN_<ID>`.

Both paths share one validated write (`source/sink.rs`): the kind must be
declared, the data must be a JSON object within the kind's size and depth
limits and without NUL characters, the time must be neither in the future nor
past retention, and the federation must be observed. The newest observation wins, so retries are safe.
Each source has its own write concurrency. Kinds declared public are served
verbatim by `GET /federations/:id/sources`. Kinds that aren't public are only
for the build's own code (`Services::source_observation`). Core can't check
what a source's data means, so a source declared public must follow the
privacy rule below.

## Process model

One process is the **worker**. It holds a Postgres advisory lock over a
dedicated connection (`runtime.rs`), runs migrations at startup and runs every
collector and projector. Any number of **API replicas** (`FO_API_ONLY=true`)
serve requests from the same database. They refuse to start until the worker
has migrated the schema, and they never start background tasks. If the worker
loses its lock connection, it stops its tasks and exits with an error, so a
process manager restarts it.

Background tasks run under `task::supervise`, which restarts a task 30 seconds
after it fails or panics. Durable work, such as repair queues and module job
tables, lives in database rows. Triggers send `pg_notify('fmo_work', topic)`,
and `work.rs` turns these into wake-ups, so workers don't poll. The rows stay
authoritative: a missed notification only delays work.

Concurrency is bounded everywhere: database pools, `FO_WORKER_CONCURRENCY`
for heavy writes, `FO_EXTERNAL_CONCURRENCY` for calls to outside services,
`FO_HTTP_CONCURRENCY` with fast rejection for requests, and shared guardian
API clients, one per set of guardians (see `AGENTS.md`).

## Storage conventions

- Core migrations are `fmo_core/schema/vN.sql`. They are only ever appended,
  never changed, and each one inserts its version into `schema_version`.
  A populated database upgrades from v11 or newer.
- Each module's tables live in its own schema, `fmo_<kind>`, created by core.
  The module's migrations come from `ObserverModule::migrations()` and are
  tracked in `module_schema_versions`.
- A module added to a build later fills its tables from session 0, because its
  projector starts at cursor 0. Admins rebuild a module with
  `POST /federations/:id/modules/:kind/reset`.

## Where new code goes

| You want to… | Put it in |
|---|---|
| Support a new Fedimint module | A new `fmo_modules/fmo_module_<kind>` crate implementing `ObserverModule`, registered in `fmo_server` |
| Collect more from guardians about every federation | A collector in `federation/`, started from `FederationObserver::new` under `supervise` |
| Derive tables from sessions | The owning module's `process_*`, or for core tables `projector.rs` |
| Feed in data from an outside service | A push source in `FO_SOURCES_FILE`, or an `ObservationSource` added with `.with_source(..)` if it pulls |
| Add an endpoint about observed federations | A handler in `federation/` (or the module's `federation_routes()`), reading stored data or read models |
| Add an admin action | A handler taking `admin::Admin` or `admin::AdminJson`, run through `admin::audited`, on a route wrapped in `map_response(admin::no_store)`. The extractors authenticate any admin, delegates included: a handler for owners only calls `admin.require_owner()` first. Test it on the route as the server mounts it |
| Change the schema | A new `fmo_core/schema/vN+1.sql` added to `store/schema.rs` |

## Privacy

Observer is public, and Fedimint's value rests on ecash privacy. Nothing it
publishes may make an end user identifiable: no figure that tells which user
holds or moves how many sats, and no lookup by payment hash or another
per-payment identifier. Gateways and other operators run public
infrastructure, so per-operator figures, such as a gateway's volume or
contract counts, may be published. When a figure covers only a handful of
transactions, as in a small federation or a quiet window, say so in the PR:
anyone who already knows one of those payments can recognise it.
