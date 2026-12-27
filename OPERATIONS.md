# Operating the observer

What an operator needs to deploy, upgrade and monitor the observer. How the
code works is documented in the code and in `AGENTS.md`.

## Processes

Run one collector instance and any number of API instances against the same
PostgreSQL database. The default instance collects data and serves HTTP. Set
`FO_API_ONLY=true` on additional API instances: they do not run migrations,
collectors, projection, retention, or administrative writes. Route
administrative requests to the collector. An API instance refuses to start
until the collector has run exactly the core and Manifold migrations its binary
knows.

The collector holds a PostgreSQL advisory lock on a dedicated connection for its
lifetime. A second collector exits rather than duplicate work, and losing that
connection stops the collector, so a process manager should restart it. This is
single active ownership, not automatic standby election. Use a direct database
connection or session pooling (transaction pooling cannot keep a session lock),
and budget one extra database connection for it.

The server reads its settings from the environment and does not load `.env`
itself. For local development:

```sh
source scripts/pg_dev/env.sh
set -a; source .env; set +a
just run
```

## Upgrade

1. Take a database backup and verify a restore in an isolated database.
2. Stop the existing collector and start the updated one. It applies the core
   schema (currently v17) and the module migrations. Populated databases upgrade
   from core v11 or newer; older ones need the previous release's migrations
   first. Each collector that takes the worker lease claims a new guardian-route
   write epoch, and PostgreSQL rejects route writes from the previous collector
   after that, so a slow outgoing collector cannot overwrite newer routes.
3. Allow time for backfills and index builds. Migrations run transactionally
   with no statement deadline and a 30 second lock deadline, and the indexes are
   regular builds: plan a maintenance window on a large database. Some module
   migrations reset only their own projector cursor to backfill from stored
   sessions (Wallet v2 deposits, Lightning v2 contract activity); the gateway
   API reports `activity_caught_up` once that replay has finished. Core v15
   builds the Lightning funding index and queues historical module activity in
   the existing session-time repair worker. The collector also fills the Activity
   source directory and verifies saved Manifold seat observations before serving
   requests, in batches of 64 federations. This reads federation configs and
   their latest saved seat observations. The aggregate activity API reports the
   number of selected federations still preparing rollups as `pending_federations`.
   Core v15 also adds a daily custody table. The collector samples the same active
   federation balances as `/federations/totals` every hour and keeps the last
   successful observation of each UTC day, not a closing balance. Each snapshot
   includes the balance coverage and number of listed federations. Collection
   starts at deployment.
   A federation's wallet ledger balance is unknown, in samples, estimates and
   `/federations/totals` alike, while any of its wallet peg-ins or peg-outs has
   no resolved amount, at any date, or when the balance is negative. The
   completeness check is read in the same statement as the balance, from two
   small partial indexes v15 adds on `transaction_inputs` and
   `transaction_outputs`; building them reads each table once during the
   upgrade. Negative balances are logged with a bounded sample of federations.
   A federation's balance is also unknown in samples and `/federations/totals`
   while its contiguous session ingestion is more than one session behind the
   count reported by a quorum of its guardians (or lacks recent guardian
   health). One session is allowed, once at least one is stored, because a
   session that has just closed can take about a minute to be stored. In the
   federation list and detail, an offline federation is checked against its
   guardians' last retained quorum report, however old, with no session
   allowed; without one its balance is unknown.
   Every hour the collector also estimates each of the previous 90 UTC days
   that has no sample: each federation's wallet balance in Observer's own ledger
   less the peg-ins and plus the peg-outs dated after that day, read in one database
   snapshot, counting federations that closed a session that day and had not
   reached their expiry. A Wallet v2 balance is polled live, so its past days
   come from the wallet's stored on-chain history instead: every deposit and
   withdrawal after the first adds one history entry holding the wallet's
   value before and after it, and the entry for the day's last such item in
   the ledger is that day's balance. A federation counts as unknown on every
   estimated day when its ledger balance is unknown, this build does not
   register a module whose balance it polls, any of its Wallet v2 items has no
   session time, or it has more than one configured Wallet v2 instance; from
   the day whose Wallet v2 history entry is not collected yet onwards; or, on
   that day, when ingestion lacks
   contiguous evidence through the day's cutoff (`day + 1` 00:00 UTC via a later
   dated session, or a quorum of guardian reports from health rounds that
   started after that cutoff, on any later day still retained) or when the
   rollback goes below zero; the collector logs a
   bounded sample of the last case.
   Estimates use a different eligibility rule than samples, so they are
   flagged, never replace a sample, stay out of the overview's 7-day change,
   and wait while session times are being repaired. The estimate reads every
   wallet and Wallet v2 input and output each federation has ever had, through
   the `(federation_id, kind)` indexes, then their transactions and session
   times by primary key; the date is only known after those lookups. On
   staging (3,411 wallet and 270 Wallet v2 items) that is 0.4 s with a warm
   cache and up to 3.5 s cold, once an hour in a read-only transaction.
4. Check `/ready`, then start API replicas with the same binary, module set and
   sources file (see [Data sources](#data-sources)), and deploy the matching
   frontend.
5. Downgrading the binary after migration is refused. Roll back by restoring a
   verified backup, or ship a forward fix.

## Limits

| Environment variable | Default | Purpose |
| --- | ---: | --- |
| `FO_API_ONLY` | `false` | Serve API without collectors or migrations |
| `FO_API_DB_CONNECTIONS` | `16` | Maximum API database connections per process |
| `FO_WORKER_DB_CONNECTIONS` | `8` | Maximum background database connections |
| `FO_WORKER_CONCURRENCY` | `4` | Concurrent ingestion/projection/backfill batches |
| `FO_EXTERNAL_CONCURRENCY` | `8` | Concurrent metadata, Wallet v2, and enrichment operations |
| `FO_HTTP_CONCURRENCY` | `128` | Concurrent application requests per process |
| `FO_HEALTH_RETENTION_DAYS` | `90` | Raw guardian history and Lightning v2 gateway health retention; `0` disables pruning |
| `FO_REPLICA_ENDPOINT_REFRESH_SECS` | `60` | Background refresh interval for verified guardian routes in shared storage, including worker catch-up and API-only replicas |

Retention must be at least 31 days when enabled. Size the sum of the pools
across all replicas below PostgreSQL's connection limit, leaving room for
maintenance. Use `sslmode=require` for remote databases with a trusted system
CA; the driver accepts `disable`, `prefer`, and `require`, not libpq's
`verify-full` spelling.

### Aggregate activity

`GET /federations/activity` reads the daily module rollup. It accepts inclusive
UTC dates `from` and `to` (up to 366 days, default 90 ending today),
`interval=day|week|month|weekday`, and `scope=all|manifold|selected`.
The Manifold scope uses observed federation seat bindings that passed
verification. For `selected`, pass up to 64 comma-separated federation IDs in
`ids`. The optional `min_guardians` and `max_guardians` apply to every scope.
The default daily view across all observed federations is shared for 30 seconds
per API process.

Each sparse bucket returns `module`, `federation_count`, `federation_volume_msat`,
`user_count`, and `user_volume_msat`. The `bucket` key is a UTC period start
(weeks start Monday) or an ISO weekday string from `1` through `7`.
`federations` includes every match. While a federation is rebuilding, it counts
toward `pending_federations` and its activity is omitted from the buckets.

Each transaction counts once, under its primary module: the first of `lnv2`,
`ln`, `walletv2`, `wallet`, `stability_pool`, `mintv2` and `mint` among its
inputs and outputs, else `other`. `federation_count` counts those transactions
and `federation_volume_msat` sums their input amounts. `user_count` and
`user_volume_msat` count operations users start: a funded transaction whose
primary module is not Lightning (for wallet modules, the wallet side's
amount), each first funding of a Lightning contract, and each Lightning v2
output with a known amount. These are module operations, not distinct users or
payments.

Every source is a public federation's ledger, but a bucket with one federation
and a handful of operations, such as a single day under the Custom scope, can
reveal individual amounts to anyone who already knows one of those payments.

`GET /federations/activity/sources` returns federation IDs, names, and
configured guardian counts. It accepts `search` by name or ID prefix plus the
standard `limit` and `after` cursor.

Application requests have a 30 second deadline. Overload returns `503` with
`Retry-After`; a request deadline returns `504`. Inside it,
`/federations/totals` waits at most 5 seconds for its asset sum; past that, or
if the sum fails, it serves the counters with `active_assets: null` and logs
"Active asset total unavailable". `/health`, `/live`, `/ready`,
and `/metrics` bypass admission. Put public TLS termination, per-client rate
limits, and access controls for `/metrics` and administrative paths at the
reverse proxy.

Fedimint's connection pool keeps each guardian connection, WebSocket or Iroh,
until the remote end closes it, so Observer bounds which routes may enter its
pools. Admitted routes are not evicted until restart.

- Observed federations share one pool across at most 4,096 federations. Their
  canonical endpoints come only from federations admins add.
  Announcements have their own cap of 4,096 distinct URLs, so they cannot crowd
  out canonical routes; each guardian may introduce 16 announced URLs. A
  guardian over either announcement budget keeps its last selected route and
  logs a warning once; its newest route is still stored, and a restart or a
  fresh replica adopts it. `fmo_guardian_routes_held` counts such guardians.
- Invite lookups, including `/config/:invite/meta`, use separate pools, one
  per API secret, and up to 1,024
  `(secret, URL)` pairs. Announced and literal routes can each introduce 512,
  so a failing announced route can't use up its fallback's capacity. When
  full, lookups of new servers fail until restart; rate-limit `/config` at the
  reverse proxy.

Endpoint discovery performs at most 64 requests per round with four concurrent
requests, and verifies at most 64 known members from each response before
rotating that source's window. Each announcement has a 4 KiB post-decode
admission limit. The pinned WebSocket and Iroh connectors receive and decode
the response before Observer can apply that check; enforcing a per-RPC
receive-side byte cap requires connector support. Observer can't verify
announcements for a federation whose config has no broadcast public keys, so
discovery doesn't run for it; it always uses its configured endpoints.

Lightning v2 gateway data comes from guardians and gateways and is bounded:
256 gateway URLs per guardian per poll, 1,024 registered and 1,024 retired
gateways per federation module instance, and probe history kept for
`FO_HEALTH_RETENTION_DAYS` (90 days by default). Contract
activity is attributed by the module key a gateway reports about itself, which
the observer cannot verify; a key claimed by more than one gateway is shown as
contested and credited to neither.

## Admin access

Adding a federation, backfills and module resets are administrative requests,
served by the collector only. Two kinds of admins exist (`fmo_core/src/admin`):

- **Owners** run the observer and can do everything, including granting and
  revoking access. They are whoever holds `FO_ADMIN_AUTH` or a key in
  `FO_ADMIN_NPUBS`. Owners are configuration, never database rows: restoring a
  database can't change them.
- **Delegates** are Nostr keys an owner granted access to, on the frontend's
  `/admin` page or with `PUT /admin/keys/:pubkey`. A delegate can add
  federations, at most 20 attempts in any 24 hours, and nothing else. At most 64
  keys hold a grant. Revoking (`DELETE /admin/keys/:pubkey`) or a grant's expiry
  takes effect with the delegate's next request; there are no sessions to end.

| Environment variable | Default | Purpose |
| --- | ---: | --- |
| `FO_ADMIN_AUTH` | required | Bearer token with owner rights, for scripts. A long random secret, for example from `openssl rand -hex 32`; an empty one is refused |
| `FO_ADMIN_NPUBS` | unset | Owners' Nostr public keys, `npub1…` or hex, separated by commas; at most 16. Needs `FO_PUBLIC_API_URL` |
| `FO_PUBLIC_API_URL` | unset | The API's base URL exactly as browsers reach it, the frontend's `VITE_FMO_API_BASE_URL` (`https://observer.example.com/api`). Setting it enables signing in with Nostr; unset, only the bearer token works. Must be `https`, or `http` on a loopback address |

Admins who sign in with Nostr send no password: their browser extension signs a
NIP-98 event for each request, naming its URL, method and body hash. The
observer accepts an event for 60 seconds around its timestamp and only once, so
keep the server's clock synchronized. The URL is checked against
`FO_PUBLIC_API_URL` and never against the `Host` header; if admin requests fail
with "signed for a different URL", this variable doesn't match the URL the
frontend calls. Give API replicas the same three variables: they authenticate
admins the same way before refusing them with `503`.

`GET /admin/audit` (owners) lists every administrative action with who did it,
kept indefinitely in `admin_audit_log`. Entries are written before the action
runs and get their outcome after. An entry left `started`, shown as "outcome
not recorded", was cut off, for example by the request deadline: the action
may or may not have happened, so check the actual state (is the federation
observed, did the backfill run) before trying it again.

At the reverse proxy:

- Serve admin requests over TLS only, and on the frontend's own origin, or
  allow `PUT`, `DELETE` and the `Authorization` header in its CORS policy.
- Never cache admin answers. The observer sends `Cache-Control: no-store` on
  everything under `/admin/*`, on `PUT /federations`, the backfill and module
  reset routes, and on every refused admin request. Nginx honors it unless
  `proxy_ignore_headers` lists `Cache-Control`; a cache keyed by URL would
  otherwise hand one admin's answer to anyone. Public reads keep their caching.
- Rate limit `/admin/*` and `PUT /federations` per client. A refused request
  costs the observer one signature check and at most one indexed lookup.
- Don't log the `Authorization` header. A signed event is useless after a
  minute, but the bearer token is not.

Owners should use a Nostr key kept for administration, and approve "HTTP auth"
(kind 27235) signing requests only on the observer's own site: any site can ask
an extension to sign one, and a signed request works from anywhere for a
minute.

To take all access from a key that is lost or leaked:

1. Remove it from `FO_ADMIN_NPUBS`, if it is listed there, and restart the
   collector and every API replica.
2. Revoke its grant, if it has one, on the admin page's Access tab or with
   `DELETE /admin/keys/:pubkey`. A key granted delegate access before it was
   made an owner keeps that grant when it stops being an owner. The Access tab
   marks such keys "also an owner", and the collector logs a warning for each
   at startup.

Its next request is refused. Requests it signed in the last minute were
already accepted or are refused as used. If the token leaks, change
`FO_ADMIN_AUTH` and restart.

## Data sources

Services outside the build push observations about federations to
`PUT /sources/:source/federations/:federation_id/:kind` (see `ARCHITECTURE.md`).
Push sources are declared at deploy time:

| Environment variable | Default | Purpose |
| --- | ---: | --- |
| `FO_SOURCES_FILE` | unset | Path of the JSON document declaring the push sources and their kinds (format in `fmo_core/src/source/config.rs`); unset declares none |
| `FO_SOURCE_TOKEN_<ID>` | none | Bearer token of the push source `<id>`, its id in upper case (`FO_SOURCE_TOKEN_UPTIME_PROBE`); 32 to 512 bytes, for example from `openssl rand -hex 32` |

The file holds no secrets; the tokens do, so keep them out of it and out of
logs. Startup fails if a declared source has no token or a short one.

Give the collector and every API replica the same sources file and tokens. Any
instance accepts pushes and serves `GET /federations/:id/sources`, so a replica
without them answers that source's pushes with `401` and leaves its public
observations out. The collector deletes observations past their kind's
retention, and those of sources or kinds it no longer declares 30 days after
their last write; it does so whether or not it declares any sources. `/metrics`
counts each source's writes in
`fmo_source_observations_total{source,result}`, with `result` one of `stored`,
`superseded` or `rejected`.

## Egress policy

Use a public HTTPS URL that serves the metadata override file without a
redirect. The observer pins requests to the resolved addresses, bypasses
proxies, and does not follow redirects. A file can contain overrides for
multiple federations. Each override cache holds up to 16 files of at most
1 MiB each. Entries stay fresh for one hour, but the cache can evict them
sooner or keep them in memory after they become stale. The URL limit is
8 KiB. DNS, connection setup, and response reads share a ten-second deadline.

For observed federations, the observer continues to serve the last successful
override after a failed refresh, even if an old HTTP or redirecting URL now
fails every time. Look for `Metadata override refresh failed` with the
federation ID. Use the final public HTTPS address for the override URL.
For an already-observed federation, the observer reads the URL from its
stored config, so changing the upstream config alone does not change the
URL this observer uses. Without a persisted observation, a fresh inspection
falls back to other metadata sources.

Guardian routes can change through signed announcements, gateway endpoints
come from guardians, and gateway Iroh addresses come from discovery records the
gateway operator publishes. A valid signature authenticates who announced a
destination; it does not establish that the destination is safe. HTTPS gateway
probes are pinned to public addresses in code. A guardian whose configured
endpoint is public cannot announce a non-public IP address or `localhost`, but
announced hostnames are not resolved, and guardian WebSocket/Iroh and gateway
Iroh connections are not pinned, so authenticated input can still direct
traffic to private addresses. The public config inspector also connects to
guardian URLs from user-supplied invite codes. Enforce this at the network
layer: run the observer as a dedicated user, container or network namespace and
drop its outbound traffic to non-public destinations, allowing first the few
internal services it needs. With nftables, for example:

```
table inet fmo_egress {
  chain output {
    type filter hook output priority 0; policy accept;
    meta skuid != "fmo" accept
    # Replies on connections already allowed, including API responses to a
    # reverse proxy on loopback. Only new outbound connections are restricted.
    ct state established,related accept
    ip daddr 10.0.0.53 udp dport 53 accept   # resolver
    ip daddr 10.0.0.53 tcp dport 53 accept
    ip daddr 10.0.0.20 tcp dport 5432 accept # PostgreSQL
    oifname "lo" tcp dport 5432 accept       # or a local PostgreSQL
    ip daddr { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16,
               172.16.0.0/12, 192.0.0.0/24, 192.0.2.0/24, 192.88.99.0/24,
               192.168.0.0/16, 198.18.0.0/15, 198.51.100.0/24, 203.0.113.0/24,
               224.0.0.0/4, 240.0.0.0/4 } drop
    ip6 daddr != 2000::/3 drop
    ip6 daddr { 2001::/23, 2001:db8::/32, 2002::/16, 3fff::/20 } drop
  }
}
```

The `ct state` rule must come before the destination drops: the observer's
replies to a reverse proxy (for example Nginx on `127.0.0.1`) are outbound
packets from the observer's user, and without it they would hit the
`127.0.0.0/8` drop. A new connection to a private address is still dropped on
its first packet, so it never becomes established. Replace the example
addresses with your resolver and database, and add any other internal
dependency (a self-hosted mempool instance, metrics push) before the drop
rules. These ranges match the HTTPS policy in
`fmo_modules/fmo_module_lnv2/src/public_http.rs`. Check the rules after enabling
them: probes should keep succeeding for public gateways, the observer should
still reach its database and resolver, and the API should still answer through
the proxy.

## Manifold discovery

The collector reads Manifold guardian and FLIP-provider advertisements from
Nostr relays and checks guardians' PeerBadge trust credentials.

| Variable | Meaning |
| --- | --- |
| `FO_MANIFOLD_RELAYS` | Comma-separated relays to read (default: Manifold's production relays). Empty turns the collector off |
| `FO_MANIFOLD_TRUSTED_ISSUERS` | Comma-separated PeerBadge issuer keys (x-only hex) trusted as roots, replacing the default: Manifold's production issuers, copied from the `fedibtc/manifold` revision the Fedi app pins (`MANIFOLD_PRODUCTION_ISSUERS` and `MANIFOLD_ISSUERS_REVISION` in `fmo_core/src/manifold/collector.rs`, authorities in `fmo_core/src/manifold/fixtures/`). Empty trusts no issuer; an invalid key stops the server at startup |

Anyone can publish a self-signed advertisement, so retention is the observer's
own (`collector::Retention`), whatever expiry an advertisement claims:

- Advertisements dated more than 5 minutes ahead are refused, and each goes 30
  days after its creation.
- At most 5000 anonymous advertisements are kept per kind, newest first, and
  apart from them at most 1000 of protected guardians: those bound to a seat
  of an observed federation, or holding a sound, unrevoked credential from a
  trusted issuer. Each sync also fetches protected guardians by author, so a
  flood of anonymous advertisements can't hide them. Each guardian keeps at
  most 50 versions.
- Presence history goes with a key's last advertisement unless the key holds a
  seat.

The collector derives each advertisement's listing and credential evidence
once (Manifold migration 4), so `/manifold/*` requests neither parse payloads
nor verify signatures. Credentials are verified with Fedi's PeerBadge SDK
against the pinned authorities, as the Fedi app does
(`fmo_core/src/manifold/peerbadge.rs`). Revocations are read every sync from
the locations the authorities name, page by page until a page brings nothing
new; a short relay answer, a lost message or the page bound fails the read. A
credential shows as verified only while its issuer's revocations were read in
full within the last 15 minutes (`fmo_manifold.revocation_checks`).

Manifold migration 5 adds `fmo_manifold.seat_movements`. Start the worker to
apply it before starting updated API replicas. The metadata poll records a
movement when a verified seat changes Manifold Guardian keys. It keeps the
last verified assignments through missing or invalid directories and can use
the latest saved pre-upgrade snapshot as a baseline if it still verifies.
History records when the observer first saw each change, including moves
back to a previous guardian. The consensus metadata provides no reason for a
move, and movements that happened entirely between successful polls are
unavailable.

The daily `manifold-issuers` workflow (`scripts/check-manifold-issuers.sh`)
opens an issue when Fedi's pinned roster or authorities differ from these
copies. The relays are outbound connections: allow them in the egress rules
above.

## Monitoring

`/live` (and legacy `/health`) is liveness. `/ready` checks the database and
local worker ownership; it does not assert that every federation is
synchronized. `/metrics` exposes HTTP request, error and rejection counters, a
latency histogram, pool usage, local worker health, and guardian route
admission (`fmo_guardian_announced_urls_admitted`, `fmo_guardian_routes_held`). Responses carry an
`x-request-id`.

Monitor snapshot ages, queue backlog, and module lag alongside HTTP percentiles:

```sql
SELECT kind, max(now() - observed_at) AS oldest FROM federation_observations GROUP BY kind;
SELECT count(*) AS pending_timestamp_repairs FROM session_time_repairs;
SELECT count(*) AS pending, min(retry_at) AS next_retry, max(attempts) FROM fmo_wallet.enrichment_jobs;
SELECT count(*) AS pending, min(retry_at) AS next_retry FROM fmo_walletv2.deposit_jobs;
SELECT c.module_kind, encode(c.federation_id, 'hex') AS federation,
       s.session_count - c.next_session AS sessions_behind, c.updated_at
FROM module_cursors c JOIN federation_session_counts s USING (federation_id);
```

Also alert on disk usage: raw guardian samples are pruned gradually, so a large
backlog takes time to drain.

An offline federation that is not past an announced expiry is presumed shut down
while no guardian has answered for 30 days and the collector polled it in at
least 90% of those hours. A collector outage of more than three days therefore
moves presumed federations back to the offline list, although none of them
answered; they return after 27 days of polling.

The v14 upgrade queues session timestamp and daily activity repairs for
federations with stored Unix time votes. Repairs run in the background; watch
`pending_timestamp_repairs` as the queue drains. The observer keeps each
peer's latest vote across sessions and uses the configured quorum of the
lowest usable time-clock module instance. It dates sessions by block time
until the clock reaches quorum. Votes before Bitcoin genesis or more than
24 hours ahead of the observer are out of range. The observer records the
upper bound when it stores the session, so the passage of time does not
make a rejected vote eligible on replay. For older sessions without a
recorded observation time, the observer uses the upgrade transaction's
time as the baseline. When a worker first registers a usable clock on an
existing federation, it schedules another repair if an earlier worker
already repaired the history without that clock. The worker can attribute
old votes to a single configured clock. If several clock instances were
configured, it replays the clock module from session zero to identify
each vote's source.

## Frontend delivery

Serve `robots.txt` and the generated `llms.txt` as files. Return a real `404`
when either is absent so the SPA fallback does not serve HTML. The build uses
its API base URL in `llms.txt`; pass an absolute public URL for deployments.
Use `Cache-Control: no-cache` for HTML and long-lived immutable caching for
hashed `/assets/` files. Nix store files share
timestamps, so disable mtime-based conditional responses for HTML to avoid a
false `304` between two builds. For Nginx:

```nginx
location = /robots.txt { try_files $uri =404; }
location = /llms.txt { try_files $uri =404; }
location = /index.html {
    ssi on;
    ssi_silent_errors on;
    add_header Cache-Control "no-cache" always;
    etag off;
    if_modified_since off;
}
location / {
    add_header Cache-Control "no-cache" always;
    etag off;
    if_modified_since off;
    try_files $uri $uri/ /index.html;
}
```

Keep `/api/` proxy routing and its cache policy separate, and validate with
`nginx -t` before reloading.

### Link previews

Chat apps and social sites build a shared link's preview from the page's HTML
without running its JavaScript. `index.html` carries generic Open Graph tags;
with the `ssi on` above, Nginx swaps them for the page's own from
`GET /link-preview?path=<page path>`: the observed/active/offline/shut-down
federation counts, reported BTC and lifetime transactions on the home page; a
federation's status, guardians, reported BTC and lifetime transactions (labeled
unfiltered, since its Activity tab defaults to funded-only, outlier-filtered
totals) on its pages; and a fixed text on the Activity, Nostr and Manifold list
pages. Other pages, unknown federation child routes, and any proxy without SSI
keep the generic tags.

The include needs its own location with its own cache, next to `/api/` in the
same server. The block is complete, so it doesn't rely on settings from other
locations. Instances can share the zone, such as staging and production,
because the key includes the upstream:

```nginx
# http context
proxy_cache_path /var/cache/nginx-link-previews keys_zone=link-previews:1m
                 inactive=10m max_size=50m;

# The page a preview belongs to, matching App.tsx, for both the request and
# the cache key: without query strings and valid child tabs, case-insensitive
# like the router, and empty for unknown routes or pages without a preview
map $request_uri $link_preview_page {
    default "";
    "~^/(?:[?#]|$)" /;
    "~*^/activity/?(?:[?#]|$)" /activity;
    "~*^/nostr/?(?:[?#]|$)" /nostr;
    "~*^/manifold/guardians/?(?:[?#]|$)" /manifold/guardians;
    "~*^/manifold/flip/?(?:[?#]|$)" /manifold/flip;
    "~*^/federations/(?<federation_id>[0-9a-f]{64})(?:/(?:guardians|reliability|gateways(?:/v2)?|activity|utxos|assets|config))?/?(?:[?#]|$)" "/federations/$federation_id";
}

# server context
location = /api/link-preview {
    internal;
    if ($link_preview_page = "") { return 204; }

    proxy_pass http://127.0.0.1:3000/link-preview?path=$link_preview_page;
    # SSI includes the response as it arrives, so it can't be compressed
    proxy_set_header Accept-Encoding "";
    proxy_connect_timeout 1s;
    proxy_read_timeout 3s;

    proxy_cache link-previews;
    # Case variants of a federation ID get distinct Nginx keys, but share one
    # in-memory entry in the API and emit canonical lowercase og:url tags
    proxy_cache_key $proxy_host$link_preview_page;
    # The API varies by origin and encoding, which would split the cache by the
    # visitor's request headers
    proxy_ignore_headers Vary;
    proxy_cache_valid 200 1m;
    proxy_cache_valid 500 502 503 504 10s;
    proxy_cache_use_stale error timeout updating http_500 http_502 http_503 http_504;
    proxy_cache_background_update on;
    proxy_cache_lock on;
    proxy_cache_lock_timeout 3s;

    # SSI would put an error's body in the page: answer with nothing instead,
    # which keeps the generic tags
    proxy_intercept_errors on;
    error_page 400 404 500 502 503 504 = @no_link_preview;
}
location @no_link_preview {
    return 204;
}
```

HTML navigation never waits on database queries:

- The API serves `/link-preview` strictly from a bounded in-memory cache (512
  observed federations, 1,024 missing or failed IDs). One background task
  refreshes only the fields each preview needs, with a 2-second deadline per
  refresh and a bounded queue of 64 pending federation IDs.
- The home preview is warmed at startup and refreshed every minute in the
  background, followed by up to 512 observed federations (active ones first), so
  first shares of listed federation links already have their own preview. An
  uncached federation ID is queued ahead of pre-warming and answered immediately
  with an empty `200` and `Cache-Control: no-store` so Nginx keeps the generic
  tags without caching the empty placeholder; once warmed, it caches the preview
  for 1 minute and refreshes it in the background after that.
- Confirmed unobserved federation IDs return a cacheable empty `200` for 1
  minute, keeping the generic tags without re-querying the database.
- While lookups fail, both the API and Nginx keep serving the last cached
  preview, or the generic tags if there is none. The API answers `503` with no
  body when no cached copy exists, and retries after 10 seconds.

`proxy_read_timeout` is not a total deadline: it only limits the time between
two reads, so it covers an API that stops answering, not one that sends its
response slowly.

Set `FO_PUBLIC_URL` to the site's origin, such as
`https://observer.fedimint.org`, to add absolute `og:url` and `og:image` links;
the server refuses to start if it is not an `http` or `https` origin.

After a change, inspect the full `<head>` (not only lines matching `og:`) with
`curl -s <page URL> | sed -n '/<head>/,/<\/head>/p'`:

- Check `/`, `/activity`, `/nostr`, `/manifold/guardians`, `/manifold/flip`,
  `/federations/<id>`, a valid child route such as `/federations/<id>/guardians`,
  and an uppercase `/federations/<UPPER_ID>` (which should emit a canonical
  lowercase `og:url`).
- Check that an unknown federation child route such as
  `/federations/<id>/unknown` and other unmatched routes keep the generic tags.
- **Cold error**: with no cached entry for the page and the API stopped or
  answering `503`, confirm the full `<head>` has the generic tags and no error
  text.
- **Stale hit**: warm a page's cache entry, wait past the 1-minute freshness
  window, then stop the API or answer `503`, and confirm the response still
  serves the last cached preview and no error text.

## Tests

```sh
nix develop -c just final-check
cd fmo_frontend_react && npm ci && npm run lint && npm run build && npm test
```

The database regressions are ignored by default and run in CI. They never use
`FO_DATABASE`. A manually supplied `FMO_TEST_DATABASE` must be empty,
disposable, and exclusive to one run. The core activity metadata, work
notification, wallet v2, and Lightning v2 regressions roll back their fixtures
in one transaction; the core activity, custody, session-range, and most
observer tests use temporary tables. The remaining tests commit fixtures into
schemas they attempt to drop on completion — including the fixed `fmo_manifold`
schema in the seat-movement test (not a unique per-test schema) — and cleanup
is not guaranteed after interruption.

Locally, after `just pg_start`, run `just test-postgres` inside `nix develop`.
It reads one target, the server in `PGHOST`, `PGPORT`, `PGUSER` and
`PGPASSWORD`. On that server it creates a scratch database for the Rust
regressions, runs `fmo_core/tests/run-session-time-repair.sh` (which creates
and drops its own databases to check upgrades from v11), and attempts to drop
them on exit. It refuses to start if `FMO_TEST_DATABASE`, `PGHOSTADDR`,
`PGSERVICE`, or `PGSERVICEFILE` is set.

To use an existing empty, disposable database exclusively for one Rust test
run, set `FMO_TEST_DATABASE` and run them directly. Run the shell suite
separately, with `PG*` pointing at a server where it may create and drop
databases (without `PGHOSTADDR`, `PGSERVICE`, or `PGSERVICEFILE` overrides):

```sh
FMO_TEST_DATABASE=postgresql://... cargo test --workspace postgres_ -- --ignored --test-threads=1
PGHOST=... PGPORT=... PGUSER=... fmo_core/tests/run-session-time-repair.sh
```

A read-only Iroh smoke test takes `FMO_LNV2_LIVE_FEDERATION` and
`FMO_LNV2_LIVE_GATEWAY`:
`cargo test -p fmo_module_lnv2 public_gateway_routing_info -- --ignored --nocapture`.
