use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use deadpool_postgres::{GenericClient, Transaction};
use fedimint_api_client::api::FederationApiExt;
use fedimint_connectors::ConnectorRegistry;
use fedimint_core::config::{ClientConfig, FederationId};
use fedimint_core::core::{DynModuleConsensusItem, ModuleInstanceId};
use fedimint_core::encoding::{Decodable, Encodable};
use fedimint_core::endpoint_constants::SESSION_COUNT_ENDPOINT;
use fedimint_core::epoch::ConsensusItem;
use fedimint_core::invite_code::InviteCode;
use fedimint_core::module::ApiRequestErased;
use fedimint_core::session_outcome::SessionOutcome;
use fedimint_core::task::TaskGroup;
use fedimint_core::util::backoff_util::background_backoff;
use fedimint_core::util::retry;
use fedimint_core::{Amount, NumPeers, PeerId, TransactionId};
use fmo_api_types::{
    CustodySnapshot, FederationActivity, FederationHealth, FederationRating, FederationSummary,
    FedimintTotals,
};
use futures::stream::FuturesUnordered;
use futures::{FutureExt, Stream, StreamExt};
use postgres_from_row::FromRow;
use subtle::ConstantTimeEq;
use tokio::sync::Notify;
use tokio::time::sleep;
use tokio_postgres::IsolationLevel;
use tracing::{debug, info, info_span, warn, Instrument};

use crate::config::meta::{MetaFields, MetaFieldsExt};
use crate::config::FederationConfigCache;
use crate::federation::db::Federation;
use crate::federation::projector::ProjectorWakeups;
use crate::federation::{activity_metadata, custody, db, instance_to_kind, list};
use crate::module::{schema_name, ModuleRegistry, Services};
use crate::task::supervise;
use crate::util::{query, query_one, query_opt, query_value};

#[cfg(test)]
#[path = "observer_tests.rs"]
mod endpoint_restore_tests;

const ESPLORA_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SESSION_FETCH_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(90);
const SESSION_COUNT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SESSION_FETCHES: usize = 32;
const ACTIVE_ASSETS_DEADLINE: Duration = Duration::from_secs(5);
const CUSTODY_SAMPLE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const CUSTODY_HISTORY_DAYS: i32 = 90;
/// Custody modules polled live rather than kept in the ledger, listed so a
/// build without their module still counts their balance as unknown
const POLLED_CUSTODY_KINDS: &[&str] = &["walletv2"];
/// Federations with a negative ledger balance named in one warning
const MAX_INVALID_LEDGER_EXAMPLES: usize = 8;
const COMPARISON_DAYS: i32 = 14;
const RECENT_MONTHS: i32 = 12;
const LIVE_GUARDIAN_LOOKBACK_MINUTES: i32 = 5;
/// Sessions a live balance may trail the guardians by while one is stored
const LIVE_SESSION_LAG: u64 = 1;
const CORE_MIGRATIONS: &[&str] = &[
    include_str!("../../schema/v0.sql"),
    include_str!("../../schema/v1.sql"),
    include_str!("../../schema/v2.sql"),
    include_str!("../../schema/v3.sql"),
    include_str!("../../schema/v4.sql"),
    include_str!("../../schema/v5.sql"),
    include_str!("../../schema/v6.sql"),
    include_str!("../../schema/v7.sql"),
    include_str!("../../schema/v8.sql"),
    include_str!("../../schema/v9.sql"),
    include_str!("../../schema/v10.sql"),
    include_str!("../../schema/v11.sql"),
    include_str!("../../schema/v12.sql"),
    include_str!("../../schema/v13.sql"),
    include_str!("../../schema/v14.sql"),
    include_str!("../../schema/v15.sql"),
    include_str!("../../schema/v16.sql"),
];
/// Bitcoin block times seeded into new databases
const SEEDED_BLOCK_TIMES: &str = include_str!("../../schema/block_times.sql");
/// The migration that rewrites seeded block times in UTC
const UTC_BLOCK_TIMES_VERSION: usize = 16;
const NO_ACTIVITY: FederationActivity = FederationActivity {
    num_transactions: 0,
    amount_transferred: Amount::ZERO,
};

const GUARDIAN_ENDPOINT_REFRESH_BATCH_SIZE: i64 = 128;
const MAX_GUARDIAN_ENDPOINT_STARTUP_BATCHES: usize = 32;

use crate::federation::api_clients::{ApiClients, ApiLimits, LookupClass};
use crate::guardian_api::ApiPeers;

fn canonical_api_peers(global: &fedimint_core::config::GlobalClientConfig) -> ApiPeers {
    global
        .api_endpoints
        .iter()
        .map(|(&peer_id, endpoint)| (peer_id, endpoint.url.clone()))
        .collect()
}

fn guardian_endpoint_announcements(
    endpoints: &crate::federation::endpoints::GuardianEndpointsMap,
) -> BTreeMap<PeerId, fedimint_core::net::api_announcement::SignedApiAnnouncement> {
    endpoints
        .iter()
        .map(|(&peer_id, route)| (peer_id, route.announcement().clone()))
        .collect()
}

/// Claims the next write epoch, only while `lease` holds the worker lock
async fn claim_worker_epoch(lease: &tokio_postgres::Client) -> anyhow::Result<i64> {
    let (class_id, object_id) = crate::runtime::WORKER_LOCK;
    let row = tokio::time::timeout(
        Duration::from_secs(30),
        lease.query_opt(
            "UPDATE guardian_endpoint_write_state
             SET worker_epoch = worker_epoch + 1
             WHERE singleton = TRUE
               AND EXISTS (
                   SELECT 1 FROM pg_locks
                   WHERE locktype = 'advisory' AND granted AND pid = pg_backend_pid()
                     AND classid::bigint = $1 AND objid::bigint = $2 AND objsubid = 2
               )
             RETURNING worker_epoch",
            &[&i64::from(class_id), &i64::from(object_id)],
        ),
    )
    .await
    .context("Claiming the guardian endpoint worker epoch timed out")?
    .context("Failed to claim guardian endpoint worker epoch")?;
    Ok(row
        .context("The worker lease is no longer held; not claiming a write epoch")?
        .get(0))
}

async fn load_guardian_endpoint_inputs(
    pool: &deadpool_postgres::Pool,
    after_revision: i64,
) -> anyhow::Result<Vec<tokio_postgres::Row>> {
    let conn = pool.get().await?;
    conn.query(
        "SELECT o.federation_id, o.data, o.revision, f.config
             FROM federation_observations o
             JOIN federations f ON f.federation_id = o.federation_id
             WHERE o.kind = $1 AND o.revision > $2
             ORDER BY o.revision
             LIMIT $3",
        &[
            &crate::federation::endpoints::GUARDIAN_ENDPOINTS_OBSERVATION_KIND,
            &after_revision,
            &GUARDIAN_ENDPOINT_REFRESH_BATCH_SIZE,
        ],
    )
    .await
    .context("Failed to load persisted guardian endpoint announcements")
}

#[derive(Debug, Clone)]
pub struct FederationObserver {
    connection_pool: deadpool_postgres::Pool,
    worker_pool: deadpool_postgres::Pool,
    worker_lease: Option<Arc<tokio_postgres::Client>>,
    worker_epoch: Option<i64>,
    pub(crate) work_budget: Arc<tokio::sync::Semaphore>,
    pub(crate) external_io: Arc<tokio::sync::Semaphore>,
    pub(crate) work_notifications: crate::work::WorkNotifications,
    pub(crate) health_retention_days: u32,
    admin_auth: String,
    esplora: esplora_client::AsyncClient,
    task_group: TaskGroup,
    connectors: ConnectorRegistry,
    federation_config_cache: FederationConfigCache,
    api_clients: Arc<std::sync::Mutex<ApiClients>>,
    guardian_endpoints: Arc<
        std::sync::RwLock<
            HashMap<FederationId, crate::federation::endpoints::GuardianEndpointsMap>,
        >,
    >,
    guardian_endpoint_revision: Arc<tokio::sync::Mutex<i64>>,
    modules: ModuleRegistry,
    projector_wakeups: ProjectorWakeups,
    nostr_pool: Arc<tokio::sync::OnceCell<nostr_sdk::RelayPool>>,
    spawned_federations: Arc<std::sync::Mutex<std::collections::HashSet<FederationId>>>,
}

impl FederationObserver {
    pub async fn new(
        database: &str,
        admin_auth: &str,
        mempool_url: &str,
        modules: ModuleRegistry,
        options: &crate::runtime::RuntimeOptions,
    ) -> anyhow::Result<FederationObserver> {
        crate::manifold::check_trusted_issuers()?;
        let connection_pool = crate::runtime::pool(database, options.worker_db_connections, true)?;
        let api_pool = crate::runtime::pool(database, options.api_db_connections, false)?;
        let task_group = TaskGroup::default();
        let work_notifications = crate::work::WorkNotifications::default();
        let worker_lease = if options.api_only {
            None
        } else {
            Some(
                crate::runtime::worker_lease(
                    database,
                    task_group.clone(),
                    work_notifications.clone(),
                )
                .await?,
            )
        };

        let connectors = ConnectorRegistry::build_from_client_env()?.bind().await?;
        let esplora = esplora_client::Builder::new(mempool_url)
            .timeout(ESPLORA_REQUEST_TIMEOUT.as_secs())
            .build_async()?;

        let mut slf = FederationObserver {
            worker_pool: connection_pool.clone(),
            connection_pool,
            worker_lease,
            worker_epoch: None,
            work_budget: Arc::new(tokio::sync::Semaphore::new(options.worker_concurrency)),
            external_io: Arc::new(tokio::sync::Semaphore::new(options.external_concurrency)),
            work_notifications,
            health_retention_days: options.health_retention_days,
            admin_auth: admin_auth.to_owned(),
            esplora,
            task_group,
            api_clients: Arc::new(std::sync::Mutex::new(ApiClients::new(
                &connectors,
                ApiLimits::default(),
            ))),
            connectors,
            federation_config_cache: Default::default(),
            guardian_endpoints: Default::default(),
            guardian_endpoint_revision: Default::default(),
            modules,
            projector_wakeups: Default::default(),
            nostr_pool: Default::default(),
            spawned_federations: Default::default(),
        };

        if options.api_only {
            slf.connection_pool = api_pool;
            let version: i32 = query_value(
                &slf.connection().await?,
                "SELECT MAX(version) FROM schema_version",
                &[],
            )
            .await?;
            ensure!(
                version == CORE_MIGRATIONS.len() as i32 - 1
                    && slf.has_unix_time_clock_schema().await?,
                "Start the worker to migrate the database before API replicas"
            );
            let connection = slf.connection().await?;
            crate::manifold::check_manifold_schema(&connection).await?;
            activity_metadata::check_backfilled(&connection).await?;
            drop(connection);
            slf.restore_guardian_endpoints_at_startup().await?;
            slf.spawn_guardian_endpoint_refresh(Duration::from_secs(
                options.replica_endpoint_refresh_secs,
            ));
            return Ok(slf);
        }
        slf.setup_schema().await?;
        activity_metadata::backfill(&mut slf.connection().await?).await?;
        slf.worker_epoch = Some(slf.claim_guardian_endpoint_worker_epoch().await?);
        slf.restore_guardian_endpoints_at_startup().await?;
        slf.spawn_guardian_endpoint_refresh(Duration::from_secs(
            options.replica_endpoint_refresh_secs,
        ));

        for federation in slf.list_federations().await? {
            slf.register_unix_time_clock(&federation).await?;
            slf.spawn_observer(federation);
        }

        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "fetch block times",
            supervise("Block time fetcher", move || {
                let observer = observer.clone();
                async move {
                    observer.fetch_block_times().await;
                    Ok(())
                }
            }),
        );
        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "repair session times",
            supervise("Session time repair", move || {
                observer.clone().repair_session_times()
            }),
        );
        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "sync nostr events",
            supervise("Nostr sync", move || observer.clone().sync_nostr_events()),
        );
        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "refresh views",
            supervise("View refresher", move || {
                let observer = observer.clone();
                async move {
                    observer.refresh_views().await;
                    Ok(())
                }
            }),
        );
        slf.spawn_module_tasks();
        let manifold_relays = crate::manifold::configured_relays();
        if !manifold_relays.is_empty() {
            let observer = slf.clone();
            slf.task_group.spawn_cancellable(
                "manifold discovery",
                supervise("Manifold discovery", move || {
                    observer
                        .clone()
                        .sync_manifold_discovery(manifold_relays.clone())
                }),
            );
        }
        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "metadata snapshots",
            supervise("Metadata snapshots", move || {
                observer.clone().refresh_metadata()
            }),
        );
        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "custody snapshots",
            supervise("Custody snapshots", move || {
                observer.clone().sample_custody()
            }),
        );
        let observer = slf.clone();
        slf.task_group.spawn_cancellable(
            "custody estimates",
            supervise("Custody estimates", move || {
                observer.clone().estimate_custody_history()
            }),
        );

        if options.health_retention_days > 0 {
            let observer = slf.clone();
            let days = options.health_retention_days;
            slf.task_group.spawn_cancellable(
                "health retention",
                supervise("Health retention", move || {
                    observer.clone().prune_health(days)
                }),
            );
        }
        slf.connection_pool = api_pool;

        Ok(slf)
    }

    pub fn connectors(&self) -> &ConnectorRegistry {
        &self.connectors
    }

    /// Verified announced routes of a federation
    pub fn get_guardian_endpoints(
        &self,
        federation_id: FederationId,
    ) -> Option<crate::federation::endpoints::GuardianEndpointsMap> {
        self.guardian_endpoints
            .read()
            .expect("guardian endpoints lock poisoned")
            .get(&federation_id)
            .cloned()
    }

    /// Config endpoints with the newest stored routes applied
    pub fn latest_api_peers(
        &self,
        federation_id: FederationId,
        global: &fedimint_core::config::GlobalClientConfig,
    ) -> ApiPeers {
        let guard = self
            .guardian_endpoints
            .read()
            .expect("guardian endpoints lock poisoned");
        crate::federation::endpoints::latest_api_peers(global, guard.get(&federation_id))
    }

    async fn claim_guardian_endpoint_worker_epoch(&self) -> anyhow::Result<i64> {
        let lease = self
            .worker_lease
            .as_ref()
            .context("Only the worker may claim a guardian endpoint write epoch")?;
        claim_worker_epoch(lease).await
    }

    /// Commits routes under the write fence, then caches the committed map
    pub async fn update_guardian_endpoints(
        &self,
        federation_id: FederationId,
        endpoints: &crate::federation::endpoints::GuardianEndpointsMap,
    ) -> anyhow::Result<()> {
        let _refresh_guard = self.guardian_endpoint_revision.lock().await;
        let committed = self
            .commit_guardian_endpoints(federation_id, endpoints)
            .await?;
        self.guardian_endpoints
            .write()
            .expect("guardian endpoints write lock poisoned")
            .insert(federation_id, committed);
        Ok(())
    }

    async fn commit_guardian_endpoints(
        &self,
        federation_id: FederationId,
        proposed: &crate::federation::endpoints::GuardianEndpointsMap,
    ) -> anyhow::Result<crate::federation::endpoints::GuardianEndpointsMap> {
        let worker_epoch = self
            .worker_epoch
            .context("API-only processes cannot commit guardian endpoints")?;
        let federation_bytes = federation_id.consensus_encode_to_vec();
        let mut connection = self.connection().await?;
        let transaction = connection.transaction().await?;
        transaction
            .batch_execute("SET LOCAL lock_timeout = '5s'")
            .await?;

        let state = transaction
            .query_one(
                "SELECT worker_epoch, last_revision
                 FROM guardian_endpoint_write_state
                 WHERE singleton = TRUE
                 FOR UPDATE",
                &[],
            )
            .await
            .context("Failed to acquire guardian endpoint write fence")?;
        let active_epoch: i64 = state.get(0);
        let last_revision: i64 = state.get(1);
        ensure!(
            worker_epoch == active_epoch,
            "Guardian endpoint worker epoch changed during handoff"
        );
        let epoch_setting = worker_epoch.to_string();
        transaction
            .query_one(
                "SELECT set_config('fmo.guardian_endpoint_worker_epoch', $1, TRUE)",
                &[&epoch_setting],
            )
            .await?;

        let config_bytes: Vec<u8> = transaction
            .query_one(
                "SELECT config FROM federations WHERE federation_id = $1",
                &[&federation_bytes],
            )
            .await
            .context("Federation config is missing while committing guardian endpoints")?
            .get(0);
        let config = fedimint_core::config::ClientConfig::consensus_decode_whole(
            &config_bytes,
            &Default::default(),
        )
        .context("Failed to decode federation config while committing guardian endpoints")?;
        ensure!(
            config.calculate_federation_id() == federation_id,
            "Stored config does not match the guardian endpoint federation"
        );

        let observation_kind = crate::federation::endpoints::GUARDIAN_ENDPOINTS_OBSERVATION_KIND;
        let stored_data = transaction
            .query_opt(
                "SELECT data FROM federation_observations
                 WHERE federation_id = $1 AND kind = $2",
                &[&federation_bytes, &observation_kind],
            )
            .await?
            .map(|row| row.get::<_, serde_json::Value>(0));
        let stored_announcements = match stored_data.clone().map(
            serde_json::from_value::<
                BTreeMap<PeerId, fedimint_core::net::api_announcement::SignedApiAnnouncement>,
            >,
        ) {
            None => BTreeMap::new(),
            Some(Ok(announcements)) => announcements,
            Some(Err(err)) => {
                warn!(%federation_id, %err, "Replacing malformed stored guardian endpoints");
                BTreeMap::new()
            }
        };

        let (durable, _) = crate::federation::endpoints::verify_and_merge_announcements(
            federation_id,
            &config.global,
            &BTreeMap::new(),
            &stored_announcements,
        );
        let (committed, _) = crate::federation::endpoints::verify_and_merge_announcements(
            federation_id,
            &config.global,
            &durable,
            &guardian_endpoint_announcements(proposed),
        );
        let committed_data = serde_json::to_value(guardian_endpoint_announcements(&committed))
            .context("Failed to serialize committed guardian endpoints")?;

        if stored_data.as_ref() != Some(&committed_data) {
            let next_revision = last_revision
                .checked_add(1)
                .context("Guardian endpoint revision exhausted")?;
            transaction
                .execute(
                    "UPDATE guardian_endpoint_write_state
                     SET last_revision = $1
                     WHERE singleton = TRUE",
                    &[&next_revision],
                )
                .await?;
            transaction
                .execute(
                    "INSERT INTO federation_observations(federation_id, kind, data, revision)
                     VALUES ($1, $2, $3, $4)
                     ON CONFLICT(federation_id, kind) DO UPDATE SET
                         data = EXCLUDED.data,
                         observed_at = now(),
                         revision = EXCLUDED.revision",
                    &[
                        &federation_bytes,
                        &observation_kind,
                        &committed_data,
                        &next_revision,
                    ],
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(committed)
    }

    async fn restore_guardian_endpoints_at_startup(&self) -> anyhow::Result<()> {
        for _ in 0..MAX_GUARDIAN_ENDPOINT_STARTUP_BATCHES {
            if !self.load_guardian_endpoint_batch().await? {
                return Ok(());
            }
        }
        warn!(
            rows = MAX_GUARDIAN_ENDPOINT_STARTUP_BATCHES
                * usize::try_from(GUARDIAN_ENDPOINT_REFRESH_BATCH_SIZE)
                    .expect("positive endpoint refresh batch size"),
            "Guardian endpoint startup restore reached its bounded row budget; continuing in the background"
        );
        Ok(())
    }

    fn spawn_guardian_endpoint_refresh(&self, refresh_interval: Duration) {
        let observer = self.clone();
        self.task_group.spawn_cancellable(
            "sync guardian endpoints",
            supervise("Guardian endpoints refresh", move || {
                let observer = observer.clone();
                async move {
                    loop {
                        match observer.load_guardian_endpoint_batch().await {
                            Ok(true) => {
                                tokio::task::yield_now().await;
                                continue;
                            }
                            Ok(false) => {}
                            Err(e) => {
                                tracing::warn!(err = %e, "Failed to refresh guardian endpoints");
                            }
                        }
                        fedimint_core::runtime::sleep(refresh_interval).await;
                    }
                }
            }),
        );
    }

    /// Verifies one batch of stored routes; returns whether more may follow
    async fn load_guardian_endpoint_batch(&self) -> anyhow::Result<bool> {
        let mut admitted_revision = self.guardian_endpoint_revision.lock().await;
        let after_revision = *admitted_revision;
        let rows = load_guardian_endpoint_inputs(&self.connection_pool, after_revision).await?;
        if rows.is_empty() {
            return Ok(false);
        }
        let batch_was_full = rows.len()
            == usize::try_from(GUARDIAN_ENDPOINT_REFRESH_BATCH_SIZE)
                .expect("positive endpoint refresh batch size");

        let mut changes = Vec::new();
        let mut max_revision = after_revision;
        for row in rows {
            let fed_bytes: Vec<u8> = row.get(0);
            let data: serde_json::Value = row.get(1);
            let revision: i64 = row.get(2);
            let config_bytes: Vec<u8> = row.get(3);
            max_revision = max_revision.max(revision);
            let federation_id =
                match FederationId::consensus_decode_whole(&fed_bytes, &Default::default()) {
                    Ok(federation_id) => federation_id,
                    Err(err) => {
                        warn!(
                            ?err,
                            "Skipping guardian endpoints with an invalid federation id"
                        );
                        continue;
                    }
                };
            let config = match fedimint_core::config::ClientConfig::consensus_decode_whole(
                &config_bytes,
                &Default::default(),
            ) {
                Ok(config) => config,
                Err(err) => {
                    warn!(%federation_id, ?err, "Skipping guardian endpoints with an invalid federation config");
                    continue;
                }
            };

            // Stored routes are re-verified, never trusted.
            let raw_announcements = match serde_json::from_value::<
                BTreeMap<
                    fedimint_core::PeerId,
                    fedimint_core::net::api_announcement::SignedApiAnnouncement,
                >,
            >(data)
            {
                Ok(announcements) => announcements,
                Err(err) => {
                    warn!(%federation_id, %err, "Failed to deserialize stored guardian endpoints");
                    continue;
                }
            };
            let existing = self
                .guardian_endpoints
                .read()
                .expect("guardian endpoints lock poisoned")
                .get(&federation_id)
                .cloned()
                .unwrap_or_default();
            let (verified, changed) = crate::federation::endpoints::verify_and_merge_announcements(
                federation_id,
                &config.global,
                &existing,
                &raw_announcements,
            );
            if changed {
                changes.push((federation_id, verified));
            }
        }

        {
            let mut cache = self
                .guardian_endpoints
                .write()
                .expect("guardian endpoints write lock poisoned");
            for (federation_id, verified) in &changes {
                cache.insert(*federation_id, verified.clone());
            }
        }
        *admitted_revision = max_revision;
        for (federation_id, verified) in changes {
            info!(
                %federation_id,
                num_endpoints = verified.len(),
                "Refreshed verified guardian endpoints"
            );
        }

        Ok(batch_was_full)
    }

    /// An observed federation's client; see [`Self::lookup_api`] for others
    pub fn federation_api(
        &self,
        global: &fedimint_core::config::GlobalClientConfig,
    ) -> anyhow::Result<fedimint_api_client::api::DynGlobalApi> {
        Ok(self.selected_api(global)?.1)
    }

    /// The route this process dials, and its client
    pub(crate) fn selected_api(
        &self,
        global: &fedimint_core::config::GlobalClientConfig,
    ) -> anyhow::Result<(ApiPeers, fedimint_api_client::api::DynGlobalApi)> {
        let federation_id = global.calculate_federation_id();
        let mut clients = self.api_clients();
        let latest = self.latest_api_peers(federation_id, global);
        clients.selected(federation_id, &canonical_api_peers(global), &latest)
    }

    fn api_clients(&self) -> std::sync::MutexGuard<'_, ApiClients> {
        self.api_clients
            .lock()
            .expect("API client cache lock poisoned")
    }

    /// Announced URLs admitted, and guardians held on an older route
    pub(crate) fn route_admission_status(&self) -> (usize, usize) {
        self.api_clients().admission_status()
    }

    pub(crate) fn federation_api_without_announcements(
        &self,
        global: &fedimint_core::config::GlobalClientConfig,
    ) -> anyhow::Result<fedimint_api_client::api::DynGlobalApi> {
        self.api_clients().canonical(
            global.calculate_federation_id(),
            &canonical_api_peers(global),
        )
    }

    /// A client for an invite's guardians, with its secret and own budget
    pub fn lookup_api(
        &self,
        global: &fedimint_core::config::GlobalClientConfig,
        api_secret: Option<String>,
    ) -> anyhow::Result<fedimint_api_client::api::DynGlobalApi> {
        let federation_id = global.calculate_federation_id();
        self.lookup_api_for_federation(federation_id, global, api_secret)
    }

    pub(crate) fn lookup_api_for_federation(
        &self,
        federation_id: FederationId,
        global: &fedimint_core::config::GlobalClientConfig,
        api_secret: Option<String>,
    ) -> anyhow::Result<fedimint_api_client::api::DynGlobalApi> {
        let mut clients = self.api_clients();
        let peers = self.latest_api_peers(federation_id, global);
        clients.lookup(LookupClass::Announced, federation_id, peers, api_secret)
    }

    /// Literal routes, the fallback when an announced route fails
    pub(crate) fn lookup_api_without_announcements(
        &self,
        federation_id: FederationId,
        global: &fedimint_core::config::GlobalClientConfig,
        api_secret: Option<String>,
    ) -> anyhow::Result<fedimint_api_client::api::DynGlobalApi> {
        self.api_clients().lookup(
            LookupClass::Literal,
            federation_id,
            canonical_api_peers(global),
            api_secret,
        )
    }

    pub fn modules(&self) -> &ModuleRegistry {
        &self.modules
    }

    pub(crate) fn nostr_pool(&self) -> &tokio::sync::OnceCell<nostr_sdk::RelayPool> {
        &self.nostr_pool
    }

    pub(crate) fn federation_config_cache(&self) -> &FederationConfigCache {
        &self.federation_config_cache
    }

    /// Client of the configured mempool instance
    pub(crate) fn esplora(&self) -> &esplora_client::AsyncClient {
        &self.esplora
    }

    pub(crate) fn task_group(&self) -> &TaskGroup {
        &self.task_group
    }

    pub(super) fn projector_wakeups(&self) -> &ProjectorWakeups {
        &self.projector_wakeups
    }

    pub(crate) fn worker(&self) -> Self {
        let mut worker = self.clone();
        worker.connection_pool = self.worker_pool.clone();
        worker
    }

    pub(crate) fn healthy(&self) -> bool {
        !self.task_group.is_shutting_down()
            && self
                .worker_lease
                .as_ref()
                .is_none_or(|client| !client.is_closed())
    }

    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        self.task_group
            .clone()
            .shutdown_join_all(Some(Duration::from_secs(10)))
            .await
    }

    pub(crate) fn pool_status(&self) -> (deadpool_postgres::Status, deadpool_postgres::Status) {
        (self.connection_pool.status(), self.worker_pool.status())
    }

    /// Starts the federation's tasks, unless this process already runs them
    fn spawn_observer(&self, federation: Federation) {
        if !self
            .spawned_federations
            .lock()
            .expect("spawned federations lock poisoned")
            .insert(federation.federation_id)
        {
            return;
        }
        let slf = self.worker();

        let federation_id = federation.federation_id;
        let config = federation.config.clone();
        self.task_group.spawn_cancellable(
            format!("Observer for {}", federation_id),
            supervise("Observer", move || {
                let slf = slf.clone();
                let config = config.clone();
                async move { slf.observe_federation_history(federation_id, config).await }
            })
            .instrument(info_span!("sessions", fed = %federation_id.to_prefix())),
        );

        let slf = self.worker();
        let federation_id = federation.federation_id;
        let config = federation.config.clone();
        self.task_group.spawn_cancellable(
            format!("Health Monitor for {}", federation_id),
            supervise("Health Monitor", move || {
                let slf = slf.clone();
                let config = config.clone();
                async move { slf.monitor_health(federation_id, config).await }
            })
            .instrument(info_span!("health", fed = %federation_id.to_prefix())),
        );

        let federation_id = federation.federation_id;
        if federation.config.global.broadcast_public_keys.is_some() {
            let slf = self.worker();
            let config = federation.config.clone();
            self.task_group.spawn_cancellable(
                format!("Guardian endpoint monitor for {federation_id}"),
                supervise("Guardian endpoint monitor", move || {
                    let slf = slf.clone();
                    let config = config.clone();
                    async move { slf.monitor_guardian_endpoints(federation_id, config).await }
                })
                .instrument(info_span!("guardian_routes", fed = %federation_id.to_prefix())),
            );
        } else {
            info!(
                %federation_id,
                "Federation has no broadcast public keys; guardian endpoint discovery is disabled"
            );
        }

        self.spawn_projectors(&federation);
        self.spawn_module_federation_tasks(federation);
    }

    /// Runs the background task each module has for the federation.
    fn spawn_module_federation_tasks(&self, federation: Federation) {
        let services = Services::new(self.worker());
        let federation_id = federation.federation_id;
        for module in self.modules.modules() {
            if module
                .federation_task(&services, federation_id, federation.config.clone())
                .is_none()
            {
                continue;
            }
            let kind = module.kind().to_string();
            let services = services.clone();
            let config = federation.config.clone();
            self.task_group.spawn_cancellable(
                format!("{kind} module task for {federation_id}"),
                supervise(format!("{kind} module task"), move || {
                    module
                        .federation_task(&services, federation_id, config.clone())
                        .expect("the module had a task for this federation")
                })
                .instrument(info_span!("module", kind = %kind, fed = %federation_id.to_prefix())),
            );
        }
    }

    /// Runs the background task each module has for all federations, if any
    fn spawn_module_tasks(&self) {
        let services = Services::new(self.clone());
        for module in self.modules.modules() {
            if module.task(&services).is_none() {
                continue;
            }
            let kind = module.kind().to_string();
            let services = services.clone();
            self.task_group.spawn_cancellable(
                format!("{kind} module task"),
                supervise(format!("{kind} module task"), move || {
                    module.task(&services).expect("the module had a task")
                })
                .instrument(info_span!("module", kind = %kind)),
            );
        }
    }

    /// Whether the v12 database has `session_time_repairs`.
    async fn has_session_time_repair_schema(&self) -> anyhow::Result<bool> {
        query_value(
            &self.connection().await?,
            "SELECT to_regclass('session_time_repairs') IS NOT NULL",
            &[],
        )
        .await
    }

    /// Whether v13 is this release's rather than a pre-release one
    async fn has_guardian_endpoint_fence_schema(&self) -> anyhow::Result<bool> {
        query_value(
            &self.connection().await?,
            "SELECT to_regclass('guardian_endpoint_write_state') IS NOT NULL",
            &[],
        )
        .await
    }

    async fn has_unix_time_clock_schema(&self) -> anyhow::Result<bool> {
        query_value(
            &self.connection().await?,
            "SELECT to_regclass('federation_unix_time_clocks') IS NOT NULL",
            &[],
        )
        .await
    }

    async fn setup_schema(&self) -> anyhow::Result<()> {
        self.connection()
            .await?
            .batch_execute(
                "
            CREATE OR REPLACE FUNCTION get_max_version() RETURNS INTEGER AS $$
            DECLARE
                max_version INTEGER;
            BEGIN
                IF EXISTS (
                    SELECT 1
                    FROM pg_catalog.pg_tables
                    WHERE schemaname = current_schema()
                    AND tablename = 'schema_version'
                ) THEN
                    SELECT COALESCE(MAX(version), 0) INTO max_version
                    FROM schema_version;
                ELSIF EXISTS (
                    SELECT 1
                    FROM pg_catalog.pg_tables
                    WHERE schemaname = current_schema()
                    AND tablename = 'federations'
                ) THEN
                    max_version := 0;
                ELSE
                    max_version := -1;
                END IF;

                RETURN max_version;
            END;
            $$ LANGUAGE plpgsql;
            ",
            )
            .await?;

        let maybe_schema_version =
            match query_value::<i32>(&self.connection().await?, "SELECT get_max_version();", &[])
                .await?
            {
                -1 => {
                    info!("No schema version found, setting up schema");
                    None
                }
                version => Some(version as usize),
            };

        let pre_release = match maybe_schema_version {
            Some(14) => !self.has_unix_time_clock_schema().await?,
            Some(13) => !self.has_guardian_endpoint_fence_schema().await?,
            Some(12) => !self.has_session_time_repair_schema().await?,
            _ => false,
        };
        ensure!(
            !pre_release,
            "Database schema is from a pre-release build whose v12..v14 migrations were since merged into v12 and v13; restore the database from a v11 backup or start a new one"
        );
        ensure!(
            maybe_schema_version.is_none_or(|version| version < CORE_MIGRATIONS.len()),
            "Database schema is newer than this binary; use a compatible observer version"
        );

        const MIN_UPGRADE_VERSION: usize = 11;
        if let Some(version) = maybe_schema_version {
            ensure!(
                version >= MIN_UPGRADE_VERSION,
                "Database schema is at v{version}, but this version of Fedimint Observer upgrades from v{MIN_UPGRADE_VERSION} or newer; run the previous release first"
            );
        }

        for (index, sql) in CORE_MIGRATIONS.iter().enumerate() {
            if maybe_schema_version.is_none_or(|schema_version| index > schema_version) {
                let mut conn = self.connection().await?;
                let transaction = conn.transaction().await?;
                transaction
                    .batch_execute(
                        "SET LOCAL statement_timeout = 0; SET LOCAL lock_timeout = '30s'",
                    )
                    .await?;
                info!("Applying core schema v{index}");
                transaction.batch_execute(sql).await?;
                if index == UTC_BLOCK_TIMES_VERSION && maybe_schema_version.is_some() {
                    repair_seeded_block_times(&transaction).await?;
                }
                transaction.commit().await?;
            }
        }

        if query_value::<i64>(
            &self.connection().await?,
            "SELECT COUNT(*)::bigint FROM block_times",
            &[],
        )
        .await?
            == 0
        {
            self.connection()
                .await?
                .batch_execute(SEEDED_BLOCK_TIMES)
                .await?;
        }

        self.setup_module_schemas().await?;
        self.setup_manifold_schema().await
    }

    async fn setup_module_schemas(&self) -> anyhow::Result<()> {
        for kind in self.modules.kinds() {
            let module = self.modules.get(kind).expect("listed by the registry");
            let schema = schema_name(kind)?;
            let mut connection = self.connection().await?;
            connection
                .batch_execute(&format!("CREATE SCHEMA IF NOT EXISTS {schema}"))
                .await?;

            let applied = connection
                .query_opt(
                    "SELECT migrations_applied FROM module_schema_versions WHERE module_kind = $1",
                    &[&kind],
                )
                .await?
                .map_or(0, |row| row.get::<_, i32>(0) as usize);
            let migrations = module.migrations();
            ensure!(
                applied <= migrations.len(),
                "Module {kind} ran {applied} migrations but this binary only knows {}; use a compatible observer version",
                migrations.len()
            );

            for (index, sql) in migrations.iter().enumerate().skip(applied) {
                info!("Running migration {} of module {kind}", index + 1);
                let dbtx = connection.transaction().await?;
                dbtx.batch_execute(&format!(
                    "SET LOCAL statement_timeout = 0; SET LOCAL lock_timeout = '30s';
                     SET LOCAL search_path TO {schema}, public"
                ))
                .await?;
                dbtx.batch_execute(sql).await?;
                dbtx.execute(
                    "INSERT INTO module_schema_versions (module_kind, migrations_applied)
                     VALUES ($1, $2)
                     ON CONFLICT (module_kind) DO UPDATE
                         SET migrations_applied = EXCLUDED.migrations_applied",
                    &[&kind, &(index as i32 + 1)],
                )
                .await?;
                dbtx.commit().await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn connection(&self) -> anyhow::Result<deadpool_postgres::Object> {
        Ok(self.connection_pool.get().await?)
    }

    pub async fn list_federations(&self) -> anyhow::Result<Vec<db::Federation>> {
        self.federations(None).await
    }

    async fn federations(&self, only: Option<FederationId>) -> anyhow::Result<Vec<db::Federation>> {
        query_federations(&self.connection().await?, only).await
    }

    async fn meta_observations(
        &self,
        only: Option<FederationId>,
    ) -> anyhow::Result<HashMap<FederationId, MetaFields>> {
        query_meta_observations(&self.connection().await?, only).await
    }

    pub async fn list_federation_summaries(&self) -> anyhow::Result<Vec<FederationSummary>> {
        self.federation_summaries(None).await
    }

    /// One federation's summary with its config outline, reading only that
    /// federation's rows
    pub(crate) async fn federation_summary(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<FederationSummary>> {
        Ok(self
            .federation_summaries(Some(federation_id))
            .await?
            .into_iter()
            .find(|summary| summary.id == federation_id))
    }

    /// Every federation's summary, or with `only` just that federation's,
    /// which then also carries its config outline
    async fn federation_summaries(
        &self,
        only: Option<FederationId>,
    ) -> anyhow::Result<Vec<FederationSummary>> {
        let now = list::unix_now();
        let asset_snapshot = async {
            let mut connection = self.connection().await?;
            let transaction = connection
                .build_transaction()
                .isolation_level(IsolationLevel::RepeatableRead)
                .read_only(true)
                .start()
                .await?;
            let federations = query_federations(&transaction, only).await?;
            let health =
                crate::federation::guardians::guardian_health_summary(&transaction, only).await?;
            let metas = query_meta_observations(&transaction, only).await?;
            let silent = silent_offline(
                &transaction,
                &federations,
                &health,
                &metas,
                now,
                list::SILENCE_LOOKBACK,
            )
            .await?;
            let assets =
                covered_wallet_assets(&transaction, &federations, only, Some(&health)).await?;
            let snapshots = query_asset_snapshots(&transaction, only).await?;
            transaction.commit().await?;
            anyhow::Ok((federations, health, silent, assets, snapshots, metas))
        };
        let (
            (federations, federation_health, silent, assets, snapshots, mut metas),
            mut activity,
            mut ratings,
        ) = tokio::try_join!(
            asset_snapshot,
            self.federations_activity(7, only),
            self.federation_ratings(only),
        )?;

        let mut summaries = federations
            .into_iter()
            .map(|federation| {
                let meta = metas.remove(&federation.federation_id);
                let name = meta_field(meta.as_ref(), &federation, "federation_name");
                let expiry_timestamp = expiry_timestamp(meta.as_ref(), &federation);
                let successor = meta_field(meta.as_ref(), &federation, "federation_successor");
                (federation, name, expiry_timestamp, successor)
            })
            .map(|(federation, name, expiry_timestamp, successor)| {
                let federation_id = federation.federation_id;
                let (first_peer_id, first_peer_url) = federation
                    .config
                    .global
                    .api_endpoints
                    .first_key_value()
                    .context("Federation config has no guardians")?;
                let invite = InviteCode::new(
                    first_peer_url.url.clone(),
                    *first_peer_id,
                    federation_id,
                    None,
                )
                .to_string();
                let (module_kinds, network) = if only.is_some() {
                    self.summary_outline(&federation)
                } else {
                    (None, None)
                };
                let health = federation_health
                    .get(&federation_id)
                    .copied()
                    .unwrap_or(FederationHealth::Offline);
                Ok(FederationSummary {
                    id: federation_id,
                    name,
                    last_7d_activity: activity
                        .remove(&federation_id)
                        .unwrap_or_else(|| vec![NO_ACTIVITY; 7]),
                    deposits: self.combined_assets(&federation, &assets, &snapshots)?,
                    first_session_timestamp: None,
                    last_session_timestamp: None,
                    invite,
                    nostr_votes: ratings.remove(&federation_id).unwrap_or(FederationRating {
                        count: 0,
                        avg: None,
                    }),
                    health,
                    presumed_shut_down_since: list::presumed_shut_down_since(
                        expiry_timestamp,
                        health,
                        silent.get(&federation_id).copied(),
                        now,
                    ),
                    expiry_timestamp,
                    successor_id: successor
                        .as_deref()
                        .and_then(|successor| successor.trim().parse::<InviteCode>().ok())
                        .map(|invite| invite.federation_id())
                        .filter(|successor_id| *successor_id != federation_id),
                    successor,
                    successor_name: None,
                    module_kinds,
                    network,
                })
            })
            .collect::<anyhow::Result<Vec<FederationSummary>>>()?;

        let mut names: HashMap<FederationId, String> = summaries
            .iter()
            .filter_map(|summary| Some((summary.id, summary.name.clone()?)))
            .collect();
        if only.is_some() {
            let successors: Vec<FederationId> = summaries
                .iter()
                .filter_map(|summary| summary.successor_id)
                .collect();
            for successor_id in successors {
                if let Some(name) = self.federation_name(successor_id).await? {
                    names.insert(successor_id, name);
                }
            }
        }
        for summary in &mut summaries {
            summary.successor_name = summary.successor_id.and_then(|id| names.get(&id).cloned());
        }
        Ok(summaries)
    }

    async fn federation_name(&self, federation_id: FederationId) -> anyhow::Result<Option<String>> {
        let (federations, mut metas) = tokio::try_join!(
            self.federations(Some(federation_id)),
            self.meta_observations(Some(federation_id)),
        )?;
        Ok(federations.first().and_then(|federation| {
            meta_field(
                metas.remove(&federation_id).as_ref(),
                federation,
                "federation_name",
            )
        }))
    }

    fn summary_outline(
        &self,
        federation: &Federation,
    ) -> (Option<BTreeMap<u16, String>>, Option<String>) {
        let config = crate::util::config_to_json(federation.config.clone(), &self.modules)
            .and_then(|config| Ok(serde_json::to_value(config)?));
        match config {
            Ok(config) => {
                let (module_kinds, network) = list::config_outline(&config);
                (Some(module_kinds), network)
            }
            Err(err) => {
                warn!(
                    federation_id = %federation.federation_id,
                    ?err,
                    "Could not outline the config of a summarized federation"
                );
                (None, None)
            }
        }
    }

    /// Adds first and last observed session timestamps to a bounded set of
    /// summaries. Callers select the page before asking for these ranges.
    pub(crate) async fn attach_session_ranges(
        &self,
        summaries: &mut [FederationSummary],
    ) -> anyhow::Result<()> {
        if summaries.is_empty() {
            return Ok(());
        }
        let federation_ids: Vec<Vec<u8>> = summaries
            .iter()
            .map(|summary| summary.id.consensus_encode_to_vec())
            .collect();
        let mut ranges =
            federation_session_ranges(&self.connection().await?, &federation_ids).await?;
        for summary in summaries {
            (
                summary.first_session_timestamp,
                summary.last_session_timestamp,
            ) = ranges.remove(&summary.id).unwrap_or((None, None));
        }
        Ok(())
    }

    /// Returns daily federation activity oldest first.
    async fn federations_activity(
        &self,
        days: u32,
        only: Option<FederationId>,
    ) -> anyhow::Result<HashMap<FederationId, Vec<FederationActivity>>> {
        #[derive(Debug, FromRow)]
        struct ActivityRow {
            federation_id: Vec<u8>,
            day: NaiveDate,
            tx_count: i64,
            volume_msat: i64,
        }

        let today = chrono::Utc::now().date_naive();
        let rows = query::<ActivityRow>(
            &self.connection().await?,
            "SELECT federation_id, day, tx_count, volume_msat
             FROM federation_daily_activity
             WHERE day > $1 AND day <= $3 AND ($2::bytea IS NULL OR federation_id = $2)",
            &[
                &(today - chrono::Duration::days(days.into())),
                &federation_filter(only),
                &today,
            ],
        )
        .await?;

        let mut by_federation = HashMap::<FederationId, HashMap<NaiveDate, ActivityRow>>::new();
        for row in rows {
            by_federation
                .entry(federation_id_from_db(&row.federation_id)?)
                .or_default()
                .insert(row.day, row);
        }
        Ok(by_federation
            .into_iter()
            .map(|(federation_id, days_activity)| {
                let activity = last_n_day_iter(today, days)
                    .map(|day| {
                        days_activity
                            .get(&day)
                            .map_or(NO_ACTIVITY, |row| FederationActivity {
                                num_transactions: row.tx_count as u64,
                                amount_transferred: Amount::from_msats(row.volume_msat as u64),
                            })
                    })
                    .collect();
                (federation_id, activity)
            })
            .collect())
    }

    pub async fn get_federation(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<Federation>> {
        query_opt(
            &self.connection().await?,
            "SELECT * FROM federations WHERE federation_id = $1",
            &[&federation_id.consensus_encode_to_vec()],
        )
        .await
    }

    /// Fails unless the federation is observed.
    pub async fn ensure_observed(&self, federation_id: FederationId) -> anyhow::Result<()> {
        let observed = query_value::<bool>(
            &self.connection().await?,
            "SELECT EXISTS (SELECT 1 FROM federations WHERE federation_id = $1)",
            &[&federation_id.consensus_encode_to_vec()],
        )
        .await?;
        if !observed {
            return Err(not_observed(federation_id));
        }
        Ok(())
    }

    /// An observed federation; a 404 for any other id
    pub async fn observed_federation(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Federation> {
        self.get_federation(federation_id)
            .await?
            .ok_or_else(|| not_observed(federation_id))
    }

    pub async fn add_federation(&self, invite: &InviteCode) -> anyhow::Result<FederationId> {
        let federation_id = invite.federation_id();

        if let Some(federation) = self.get_federation(federation_id).await? {
            self.register_unix_time_clock(&federation).await?;
            self.spawn_observer(federation);
            return Ok(federation_id);
        }

        if invite.api_secret().is_some() {
            return Err(crate::error::ClientError::bad_request(
                "Federations whose invite code has an API secret can't be observed",
            )
            .into());
        }
        let config = crate::config::download_client_config(invite, self).await?;

        let observer = self.clone();
        tokio::spawn(async move {
            {
                let mut connection = observer.connection().await?;
                let transaction = connection.transaction().await?;
                activity_metadata::register(&transaction, federation_id, &config).await?;
                transaction.commit().await?;
            }
            let federation = observer
                .get_federation(federation_id)
                .await?
                .context("Stored federation is missing")?;
            observer.register_unix_time_clock(&federation).await?;
            observer.spawn_observer(federation);
            anyhow::Ok(())
        })
        .await??;

        Ok(federation_id)
    }

    async fn register_unix_time_clock(&self, federation: &Federation) -> anyhow::Result<()> {
        let decoders = self.modules.decoders_for_config(&federation.config);
        let mut selected = None;
        let mut sources = 0;
        for (&instance, cfg) in &federation.config.modules {
            let Some(module) = self.modules.get(cfg.kind.as_str()) else {
                continue;
            };
            match module.unix_time_voters(cfg, &decoders) {
                Ok(None) => {}
                Ok(Some(voters)) => {
                    sources += 1;
                    if selected.is_none() && !voters.is_empty() {
                        selected = Some((instance, cfg.kind.as_str(), voters));
                    }
                }
                Err(err) => {
                    sources += 1;
                    warn!(
                        federation_id = %federation.federation_id,
                        instance,
                        ?err,
                        "Could not decode consensus clock config"
                    );
                }
            }
        }
        let Some((instance, kind, voters)) = selected else {
            return Ok(());
        };
        let quorum = NumPeers::from(voters.len()).threshold() as i32;
        let voters: Vec<i32> = voters
            .into_iter()
            .map(|peer| peer.to_usize() as i32)
            .collect();
        let mut connection = self.connection().await?;
        let tx = connection.transaction().await?;
        let inserted = tx
            .execute(
                "INSERT INTO federation_unix_time_clocks
                    (federation_id, module_instance_id, voters, quorum, accept_legacy)
                 VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
                &[
                    &federation.federation_id.consensus_encode_to_vec(),
                    &i32::from(instance),
                    &voters,
                    &quorum,
                    &(sources == 1),
                ],
            )
            .await?;
        if inserted != 0 {
            // A worker without this module may have finished the upgrade repair
            // before a later build could register the clock.
            tx.execute(
                "SELECT schedule_read_model_rebuild($1, 0) WHERE EXISTS
                     (SELECT FROM sessions WHERE federation_id = $1)",
                &[&federation.federation_id.consensus_encode_to_vec()],
            )
            .await?;
        }
        if inserted != 0 && sources > 1 {
            // Pre-v14 rows have no module ID. Re-decode their source using the
            // normal bounded projector; its cursor and repaired rows move
            // together.
            tx.execute(
                "UPDATE module_cursors SET next_session = 0, updated_at = now()
                 WHERE federation_id = $1 AND module_kind = $2 AND EXISTS (
                     SELECT FROM unix_time_votes WHERE federation_id = $1 AND module_instance_id = -1)",
                &[&federation.federation_id.consensus_encode_to_vec(), &kind],
            ).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    // FIXME: use middleware for auth and get it out of here
    pub fn check_auth(&self, bearer_token: &str) -> crate::error::Result<()> {
        if !bool::from(self.admin_auth.as_bytes().ct_eq(bearer_token.as_bytes())) {
            return Err(crate::error::AppError::unauthorized());
        }
        if self.worker_lease.is_none() {
            return Err(crate::error::AppError::unavailable(
                "Administrative operations must be sent to the worker instance",
            ));
        }
        Ok(())
    }

    /// A repair's durable request is deleted once its rebuild is done.
    async fn repair_session_times(self) -> anyhow::Result<()> {
        let mut wakeup = self.work_notifications.subscribe("session-time-repair");
        loop {
            wakeup.borrow_and_update();
            let permit = self.work_budget.acquire().await?;
            let repaired = self.process_session_time_repair().await?;
            drop(permit);
            if repaired {
                continue;
            }
            wakeup.changed().await?;
        }
    }

    async fn fetch_block_times(self) {
        const SLEEP_SECS: u64 = 60;
        loop {
            if let Err(e) = self.fetch_block_times_inner().await {
                warn!("Error while fetching block times: {e:?}");
            }
            info!("Block sync finished, waiting {SLEEP_SECS} seconds");
            sleep(Duration::from_secs(SLEEP_SECS)).await;
        }
    }

    async fn fetch_block_times_inner(&self) -> anyhow::Result<()> {
        let esplora_client = &self.esplora;

        let next_block_height = self.last_fetched_block_height().await?.unwrap_or(820_000) + 1;
        let current_block_height = esplora_client.get_height().await?;

        info!("Fetching block times for block {next_block_height} to {current_block_height}");

        let mut block_stream = futures::stream::iter(next_block_height..=current_block_height)
            .map(move |block_height| {
                let esplora_client_inner = esplora_client.clone();
                async move {
                    let block_hash = esplora_client_inner.get_block_hash(block_height).await?;
                    let block = esplora_client_inner.get_header_by_hash(&block_hash).await?;

                    Result::<_, anyhow::Error>::Ok((block_height, block))
                }
            })
            .buffered(4);

        let mut progress = SyncProgress::new("block", next_block_height.into());
        while let Some((block_height, block)) = block_stream.next().await.transpose()? {
            self.connection()
                .await?
                .execute(
                    "INSERT INTO block_times VALUES ($1, $2)",
                    &[
                        &(block_height as i32),
                        &DateTime::from_timestamp(block.time as i64, 0)
                            .expect("Invalid timestamp")
                            .naive_utc(),
                    ],
                )
                .await?;
            progress.record(block_height.into());
        }

        Ok(())
    }

    /// Height of the newest block whose time is stored
    pub async fn last_fetched_block_height(&self) -> anyhow::Result<Option<u32>> {
        let max_height = query_value::<Option<i32>>(
            &self.connection().await?,
            "SELECT MAX(block_height) AS max_height FROM block_times",
            &[],
        )
        .await?;

        Ok(max_height.map(|max_height| max_height as u32))
    }

    async fn observe_federation_history(
        &self,
        federation_id: FederationId,
        config: ClientConfig,
    ) -> anyhow::Result<()> {
        let decoders = self.modules.decoders_for_config(&config);

        info!("Starting background job for {federation_id}");
        let next_session = self.next_session_index(federation_id).await?;
        debug!("Next session {next_session}");
        let gate = SessionFetchGate::new(next_session);
        let guardians = config
            .global
            .api_endpoints
            .keys()
            .copied()
            .collect::<Vec<_>>();
        let fetch_gate = gate.clone();
        let observer = self.clone();
        let global = config.global.clone();
        let session_stream = futures::stream::iter(next_session..)
            .map(move |session_index| {
                debug!("Starting fetch job for session {session_index}");
                let observer = observer.clone();
                let global = global.clone();
                let decoders_single = decoders.clone();
                let gate = fetch_gate.clone();
                async move {
                    let signed_session_outcome = retry(
                        format!("Waiting for session {session_index}"),
                        background_backoff(),
                        || async {
                            gate.wait_turn(session_index).await;
                            let api = match observer.federation_api(&global) {
                                Ok(api) => api,
                                Err(e) => {
                                    gate.record(false);
                                    return Err(e);
                                }
                            };
                            let result = match tokio::time::timeout(
                                SESSION_FETCH_ATTEMPT_TIMEOUT,
                                api.await_block(session_index, &decoders_single),
                            )
                            .await
                            {
                                Ok(result) => result,
                                Err(_) => Err(anyhow::anyhow!(
                                    "session {session_index} fetch attempt timed out; refreshing guardian routes"
                                )),
                            };
                            gate.record(result.is_ok());
                            result
                        },
                    )
                    .await
                    .expect("Will fail after 136 years");
                    debug!("Finished fetch job for session {session_index}");
                    (session_index, signed_session_outcome)
                }
            })
            .buffered(MAX_SESSION_FETCHES);

        sync_sessions(
            &gate,
            &guardians,
            |peer_id| self.guardian_session_count(&config.global, peer_id),
            session_stream,
            |session_index, signed_session_outcome| {
                self.store_session(
                    federation_id,
                    &config,
                    session_index,
                    signed_session_outcome,
                )
            },
        )
        .await
    }

    async fn guardian_session_count(
        &self,
        global: &fedimint_core::config::GlobalClientConfig,
        peer_id: PeerId,
    ) -> anyhow::Result<u64> {
        let api = self.federation_api(global)?;
        Ok(api
            .request_single_peer(
                SESSION_COUNT_ENDPOINT.to_owned(),
                ApiRequestErased::default(),
                peer_id,
            )
            .await?)
    }

    async fn store_session(
        &self,
        federation_id: FederationId,
        config: &ClientConfig,
        session_index: u64,
        signed_session_outcome: SessionOutcome,
    ) -> anyhow::Result<()> {
        let _permit = self.work_budget.acquire().await?;
        let mut connection = self.connection().await?;
        let dbtx = connection.transaction().await?;
        dbtx.batch_execute("SET LOCAL lock_timeout = '60s'").await?;
        let new = self
            .process_session(
                federation_id,
                config,
                session_index,
                signed_session_outcome,
                &dbtx,
            )
            .await?;
        if new {
            dbtx.execute(
                "SELECT record_new_session($1, $2)",
                &[
                    &federation_id.consensus_encode_to_vec(),
                    &(session_index as i32),
                ],
            )
            .await?;
        }
        dbtx.commit().await?;
        self.projector_wakeups.wake(federation_id);
        Ok(())
    }

    /// Stores a session and its items.
    async fn process_session(
        &self,
        federation_id: FederationId,
        config: &ClientConfig,
        session_index: u64,
        signed_session_outcome: SessionOutcome,
        dbtx: &Transaction<'_>,
    ) -> anyhow::Result<bool> {
        let inserted = dbtx
            .execute(
                "INSERT INTO sessions VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                &[
                    &federation_id.consensus_encode_to_vec(),
                    &(session_index as i32),
                    &signed_session_outcome.consensus_encode_to_vec(),
                ],
            )
            .await?;

        for (item_idx, item) in signed_session_outcome.items.into_iter().enumerate() {
            match item.item {
                ConsensusItem::Transaction(transaction) => {
                    self.process_transaction(
                        dbtx,
                        federation_id,
                        config,
                        session_index,
                        item_idx as u64,
                        transaction,
                    )
                    .await?;
                }
                ConsensusItem::Module(module_ci) => {
                    self.process_ci(
                        dbtx,
                        federation_id,
                        config,
                        session_index,
                        item_idx as u64,
                        item.peer,
                        module_ci,
                    )
                    .await?;
                }
                _ => {}
            }
        }

        debug!("Processed session {session_index} of federation {federation_id}");
        Ok(inserted == 1)
    }

    async fn process_transaction(
        &self,
        dbtx: &Transaction<'_>,
        federation_id: FederationId,
        config: &ClientConfig,
        session_index: u64,
        item_index: u64,
        transaction: fedimint_core::transaction::Transaction,
    ) -> anyhow::Result<()> {
        let fedimint_txid = transaction.tx_hash();

        dbtx.execute(
            "INSERT INTO transactions VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
            &[
                &fedimint_txid.consensus_encode_to_vec(),
                &federation_id.consensus_encode_to_vec(),
                &(session_index as i32),
                &(item_index as i32),
                &transaction.consensus_encode_to_vec(),
            ],
        )
        .await?;

        for (in_idx, input) in transaction.inputs.into_iter().enumerate() {
            let kind = instance_to_kind(config, input.module_instance_id());
            let summary = summary_or_default(
                &kind,
                "input",
                self.modules
                    .get(&kind)
                    .map(|module| module.summarize_input(&input)),
            );

            dbtx.execute(
                "INSERT INTO transaction_inputs
                 VALUES ($1, $2, $3, $4, $5, COALESCE($6, (
                     SELECT amount_msat FROM transaction_outputs
                     WHERE federation_id = $1 AND txid = $7 AND out_index = $8
                 ))) ON CONFLICT DO NOTHING",
                &[
                    &federation_id.consensus_encode_to_vec(),
                    &fedimint_txid.consensus_encode_to_vec(),
                    &(in_idx as i32),
                    &kind,
                    &summary.ln_contract_id,
                    &summary.amount_msat.map(|amt| amt as i64),
                    &summary
                        .claimed_output
                        .map(|output| output.txid.consensus_encode_to_vec()),
                    &summary.claimed_output.map(|output| output.out_idx as i32),
                ],
            )
            .await?;

            if let Some(details) = &summary.details {
                insert_input_details(dbtx, federation_id, fedimint_txid, in_idx, &kind, details)
                    .await?;
            }
        }

        for (out_idx, output) in transaction.outputs.into_iter().enumerate() {
            let kind = instance_to_kind(config, output.module_instance_id());
            let summary = summary_or_default(
                &kind,
                "output",
                self.modules
                    .get(&kind)
                    .map(|module| module.summarize_output(&output)),
            );

            dbtx.execute(
                "INSERT INTO transaction_outputs VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
                &[
                    &federation_id.consensus_encode_to_vec(),
                    &fedimint_txid.consensus_encode_to_vec(),
                    &(out_idx as i32),
                    &kind,
                    &summary.ln_contract.as_ref().map(|(kind, _id)| *kind),
                    &summary.ln_contract.as_ref().map(|(_kind, id)| id),
                    &summary.amount_msat.map(|amt| amt as i64),
                ],
            )
            .await?;

            if let Some(details) = &summary.details {
                insert_output_details(dbtx, federation_id, fedimint_txid, out_idx, &kind, details)
                    .await?;
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_ci(
        &self,
        dbtx: &Transaction<'_>,
        federation_id: FederationId,
        config: &ClientConfig,
        session_index: u64,
        item_index: u64,
        peer_id: PeerId,
        ci: DynModuleConsensusItem,
    ) -> anyhow::Result<()> {
        let kind = instance_to_kind(config, ci.module_instance_id());
        let Some(module) = self.modules.get(&kind) else {
            warn!("Consensus Item of kind {kind}. Not implemented.");
            return Ok(());
        };

        let at = CiPosition {
            federation_id,
            session_index,
            item_index,
            peer: peer_id,
        };
        if let Some(data) = module.summarize_ci(&ci) {
            insert_consensus_item(dbtx, &at, &kind, &data).await?;
        }

        if let Some(height) = module.block_height_vote(&ci) {
            insert_block_height_vote(dbtx, &at, height).await?;
        }
        if let Some(time) = module.unix_time_vote(&ci) {
            insert_unix_time_vote(dbtx, &at, ci.module_instance_id(), time).await?;
        }

        Ok(())
    }

    async fn refresh_views(self) {
        loop {
            let start = Instant::now();
            debug!("Refreshing views...");
            if let Err(e) = self.refresh_views_inner().await {
                warn!("Error while refreshing views: {e:?}");
            }
            let elapsed = start.elapsed().as_secs_f64();
            info!("Views refresh completed in {elapsed:.2}s. Waiting for next refresh window");
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    /// Refreshes the materialized views the modules declare
    async fn refresh_views_inner(&self) -> anyhow::Result<()> {
        let connection = self.connection().await?;
        for kind in self.modules.kinds() {
            let module = self.modules.get(kind).expect("listed by the registry");
            for view in module.materialized_views() {
                connection
                    .batch_execute(&format!("REFRESH MATERIALIZED VIEW CONCURRENTLY {view}"))
                    .await
                    .with_context(|| format!("refreshing {view} of module {kind}"))?;
            }
        }

        Ok(())
    }

    pub async fn get_federation_assets(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<Amount>> {
        let mut connection = self.connection().await?;
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let federations = query_federations(&transaction, Some(federation_id)).await?;
        let federation = federations
            .into_iter()
            .next()
            .ok_or_else(|| not_observed(federation_id))?;
        let health = crate::federation::guardians::guardian_health_summary(
            &transaction,
            Some(federation_id),
        )
        .await?;
        let legacy = covered_wallet_assets(
            &transaction,
            std::slice::from_ref(&federation),
            Some(federation_id),
            Some(&health),
        )
        .await?;
        let snapshots = query_asset_snapshots(&transaction, Some(federation_id)).await?;
        transaction.commit().await?;
        self.combined_assets(&federation, &legacy, &snapshots)
    }

    fn combined_assets(
        &self,
        federation: &Federation,
        legacy: &HashMap<FederationId, Option<Amount>>,
        snapshots: &HashMap<(FederationId, String), Amount>,
    ) -> anyhow::Result<Option<Amount>> {
        let Some(mut total) = legacy.get(&federation.federation_id).copied().flatten() else {
            return Ok(None);
        };
        for kind in self.polled_custody_kinds(federation) {
            let Some(amount) = snapshots.get(&(federation.federation_id, format!("assets:{kind}")))
            else {
                return Ok(None);
            };
            total = total
                .checked_add(*amount)
                .context("Federation asset total overflow")?;
        }
        Ok(Some(total))
    }

    /// The federation's configured custody modules whose balance is polled
    /// live, whether or not this build registers them
    fn polled_custody_kinds(&self, federation: &Federation) -> BTreeSet<String> {
        self.modules
            .modules()
            .filter(|module| module.reports_assets())
            .map(|module| module.kind().to_string())
            .chain(POLLED_CUSTODY_KINDS.iter().map(|kind| (*kind).to_owned()))
            .filter(|kind| crate::util::module_instance_id(&federation.config, kind).is_some())
            .collect()
    }

    pub async fn totals(&self) -> anyhow::Result<FedimintTotals> {
        let health = self.get_guardian_health_summary(None).await?;
        self.totals_with(&health, self.active_assets(&health), ACTIVE_ASSETS_DEADLINE)
            .await
    }

    /// Only the counts, asset total and lifetime transactions needed by the
    /// home page's link preview
    pub(crate) async fn home_preview_data(
        &self,
    ) -> anyhow::Result<(crate::link_preview::HomePreviewData, Vec<FederationId>)> {
        #[derive(Debug, FromRow)]
        struct TotalsRow {
            tx_count: i64,
            tx_volume_msat: i64,
        }

        let now = list::unix_now();
        let mut connection = self.connection().await?;
        let tx = read_only_tx(&mut connection).await?;
        let health = crate::federation::guardians::guardian_health_summary(&tx, None).await?;
        let federations = query_federations(&tx, None).await?;
        let mut metas = query_meta_observations(&tx, None).await?;
        let silent =
            silent_offline(&tx, &federations, &health, &metas, now, Duration::ZERO).await?;
        let totals = query_one::<TotalsRow>(
            &tx,
            "SELECT COALESCE(sum(tx_count), 0)::bigint       AS tx_count,
                    COALESCE(sum(tx_volume_msat), 0)::bigint AS tx_volume_msat
             FROM federation_totals",
            &[],
        )
        .await?;

        let mut active = Vec::new();
        let (mut offline, mut shut_down) = (0_u64, 0_u64);
        let mut other_ids = Vec::new();
        for federation in federations {
            let (_, _, group) = classify_federation(
                &federation,
                metas.remove(&federation.federation_id).as_ref(),
                &health,
                &silent,
                now,
            );
            match group {
                list::FederationGroup::Active => active.push(federation),
                list::FederationGroup::Offline => {
                    other_ids.push(federation.federation_id);
                    offline += 1;
                }
                list::FederationGroup::ShutDown => {
                    other_ids.push(federation.federation_id);
                    shut_down += 1;
                }
            }
        }
        let observed_ids = active
            .iter()
            .map(|f| f.federation_id)
            .chain(other_ids)
            .collect();
        let active_count = active.len() as u64;
        let active_assets = if active.is_empty() {
            Some(list::ActiveAssets {
                held: Amount::ZERO,
                reporting: 0,
                unknown: 0,
            })
        } else {
            let legacy = covered_wallet_assets(&tx, &active, None, None).await?;
            let snapshots = query_asset_snapshots(&tx, None).await?;
            let rows = active
                .iter()
                .map(|f| {
                    Ok((
                        list::FederationGroup::Active,
                        self.combined_assets(f, &legacy, &snapshots)?,
                    ))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Some(list::active_assets(rows)?)
        };
        tx.commit().await?;

        Ok((
            crate::link_preview::HomePreviewData {
                observed_federations: active_count + offline + shut_down,
                active_federations: active_count,
                offline_federations: offline,
                shut_down_federations: shut_down,
                active_assets,
                tx_count: u64::try_from(totals.tx_count)
                    .context("Negative total transaction count")?,
                tx_volume: Amount::from_msats(
                    u64::try_from(totals.tx_volume_msat).context("Negative total volume")?,
                ),
            },
            observed_ids,
        ))
    }

    /// Only the metadata, status, balance and lifetime totals needed by a
    /// federation page's link preview
    pub(crate) async fn federation_preview_data(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<crate::link_preview::FederationPreviewData>> {
        let now = list::unix_now();
        let mut connection = self.connection().await?;
        let tx = read_only_tx(&mut connection).await?;
        let Some(federation) = query_federations(&tx, Some(federation_id))
            .await?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let health_map =
            crate::federation::guardians::guardian_health_summary(&tx, Some(federation_id)).await?;
        let mut metas = query_meta_observations(&tx, Some(federation_id)).await?;
        let silent = silent_offline(
            &tx,
            std::slice::from_ref(&federation),
            &health_map,
            &metas,
            now,
            Duration::ZERO,
        )
        .await?;
        let meta = metas.remove(&federation_id);
        let name = meta_field(meta.as_ref(), &federation, "federation_name");
        let (health, presumed_shut_down, group) =
            classify_federation(&federation, meta.as_ref(), &health_map, &silent, now);
        let shut_down = group == list::FederationGroup::ShutDown;
        let deposits = if shut_down {
            None
        } else {
            let legacy = covered_wallet_assets(
                &tx,
                std::slice::from_ref(&federation),
                Some(federation_id),
                Some(&health_map),
            )
            .await?;
            let snapshots = query_asset_snapshots(&tx, Some(federation_id)).await?;
            self.combined_assets(&federation, &legacy, &snapshots)?
        };
        let lifetime = crate::link_preview::lifetime_activity(&tx, federation_id).await?;
        tx.commit().await?;

        Ok(Some(crate::link_preview::FederationPreviewData {
            id: federation_id,
            name,
            health,
            shut_down,
            presumed_shut_down,
            guardians: federation.config.global.api_endpoints.len(),
            deposits,
            lifetime,
        }))
    }

    /// The counters, plus the asset sum if `assets` finishes within `deadline`
    async fn totals_with(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
        assets: impl std::future::Future<Output = anyhow::Result<list::ActiveAssets>>,
        deadline: Duration,
    ) -> anyhow::Result<FedimintTotals> {
        #[derive(Debug, FromRow)]
        struct FedimintTotalsResult {
            federations: i64,
            tx_count: i64,
            tx_volume: i64,
            activity_pending: bool,
        }

        #[derive(Debug, FromRow)]
        struct DailyActivity {
            tx_count: i64,
            volume_msat: i64,
        }

        #[derive(Debug, FromRow)]
        struct DailyCustody {
            day: NaiveDate,
            assets_msat: i64,
            reporting: i64,
            unknown: i64,
            observed_federations: Option<i64>,
            estimated: bool,
        }

        let offline_federations = health
            .values()
            .filter(|&health| *health == FederationHealth::Offline)
            .count() as u64;

        let today = Utc::now().date_naive();
        let mut connection = self.connection().await?;
        // One snapshot, so the counters and the daily and monthly buckets
        // agree.
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let federations = query_federations(&transaction, None).await?;
        let mut metas = query_meta_observations(&transaction, None).await?;
        let now = list::unix_now();
        let silent = silent_offline(
            &transaction,
            &federations,
            health,
            &metas,
            now,
            Duration::ZERO,
        )
        .await?;
        let mut active_federations = 0_u64;
        let mut offline_group_federations = 0_u64;
        for federation in &federations {
            let expiry =
                expiry_timestamp(metas.remove(&federation.federation_id).as_ref(), federation);
            let fed_health = health
                .get(&federation.federation_id)
                .copied()
                .unwrap_or(FederationHealth::Offline);
            let presumed = list::presumed_shut_down_since(
                expiry,
                fed_health,
                silent.get(&federation.federation_id).copied(),
                now,
            );
            match list::group_for(expiry, fed_health, presumed, now) {
                list::FederationGroup::Active => active_federations += 1,
                list::FederationGroup::Offline => offline_group_federations += 1,
                list::FederationGroup::ShutDown => {}
            }
        }
        let totals = query_one::<FedimintTotalsResult>(
            &transaction,
            "
                SELECT (SELECT count(*) from federations)::bigint as federations,
                       COALESCE(sum(tx_count), 0)::bigint         as tx_count,
                       COALESCE(sum(tx_volume_msat), 0)::bigint   as tx_volume,
                       EXISTS (SELECT 1 FROM session_time_repairs
                               WHERE block_height = -1 OR attempted_at IS NOT NULL) AS activity_pending
                FROM federation_totals
            ",
            &[],
        )
        .await?;
        let recent = query::<DailyActivity>(
            &transaction,
            "WITH activity AS (
                SELECT day, SUM(tx_count)::bigint AS tx_count, SUM(volume_msat)::bigint AS volume_msat
                FROM federation_daily_activity
                WHERE day BETWEEN $1::date - $2::integer AND $1::date - 1
                GROUP BY day
             )
             SELECT COALESCE(tx_count, 0) AS tx_count, COALESCE(volume_msat, 0) AS volume_msat
             FROM generate_series(1, $2::integer) AS days(ago)
             LEFT JOIN activity ON day = $1::date - ago
             ORDER BY ago DESC",
            &[&today, &COMPARISON_DAYS],
        )
        .await?;
        let first_month = today
            .with_day(1)
            .and_then(|month| month.checked_sub_months(Months::new(RECENT_MONTHS.unsigned_abs())))
            .context("Twelve months before the current one are a valid date")?;
        let months = query::<DailyActivity>(
            &transaction,
            "WITH activity AS (
                SELECT date_trunc('month', day::timestamp)::date AS month,
                       SUM(tx_count)::bigint AS tx_count, SUM(volume_msat)::bigint AS volume_msat
                FROM federation_daily_activity
                WHERE day >= $1::date AND day < ($1::date + make_interval(months => $2::integer))::date
                GROUP BY 1
             )
             SELECT COALESCE(tx_count, 0) AS tx_count, COALESCE(volume_msat, 0) AS volume_msat
             FROM generate_series(0, $2::integer - 1) AS months(n)
             LEFT JOIN activity ON month = ($1::date + make_interval(months => n))::date
             ORDER BY n",
            &[&first_month, &RECENT_MONTHS],
        )
        .await?;
        let custody = query::<DailyCustody>(
            &transaction,
            "SELECT day, assets_msat, reporting, unknown, observed_federations, estimated FROM observer_daily_custody
             WHERE day >= $1::date - $2::integer AND day <= $1::date ORDER BY day",
            &[&today, &CUSTODY_HISTORY_DAYS],
        )
        .await?;
        transaction.commit().await?;
        drop(connection);

        let assets =
            list::available_assets(tokio::time::timeout(deadline, assets).await.unwrap_or_else(
                |_| {
                    Err(anyhow::anyhow!(
                        "Active asset total took longer than {deadline:?}"
                    ))
                },
            ));
        let activity = |row: DailyActivity| FederationActivity {
            num_transactions: row.tx_count as u64,
            amount_transferred: Amount::from_msats(row.volume_msat as u64),
        };

        Ok(FedimintTotals {
            federations: (totals.federations as u64).saturating_sub(offline_federations),
            observed_federations: Some(totals.federations as u64),
            active_federations: Some(active_federations),
            offline_federations: Some(offline_group_federations),
            tx_count: totals.tx_count as u64,
            tx_volume: Amount::from_msats(totals.tx_volume as u64),
            active_assets: assets.and_then(|assets| assets.known_held()),
            active_assets_unknown: assets.map(|assets| assets.unknown),
            active_assets_reporting: assets.map(|assets| assets.reporting),
            recent_activity: recent.into_iter().map(activity).collect(),
            activity_today: Some(today),
            recent_months: months.into_iter().map(activity).collect(),
            activity_pending: totals.activity_pending,
            custody_history: custody
                .into_iter()
                .map(|row| CustodySnapshot {
                    day: row.day,
                    assets: Amount::from_msats(row.assets_msat as u64),
                    reporting: row.reporting as u64,
                    unknown: row.unknown as u64,
                    observed_federations: row.observed_federations.map(|count| count as u64),
                    estimated: row.estimated,
                })
                .collect(),
        })
    }

    async fn sample_custody(self) -> anyhow::Result<()> {
        loop {
            let health = self.get_guardian_health_summary(None).await?;
            self.record_custody_sample(&health).await?;
            sleep(CUSTODY_SAMPLE_INTERVAL).await;
        }
    }

    /// Stores the sample under its balance snapshot's UTC day unless no active
    /// federation reported a balance; returns the snapshot time
    async fn record_custody_sample(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
    ) -> anyhow::Result<chrono::DateTime<Utc>> {
        let (assets, observed_at) =
            tokio::time::timeout(ACTIVE_ASSETS_DEADLINE, self.active_assets_at(health))
                .await
                .context("Custody sample timed out")??;
        if assets.reporting == 0 {
            return Ok(observed_at);
        }
        self.connection()
            .await?
            .execute(
                "INSERT INTO observer_daily_custody
                     (day, observed_at, assets_msat, reporting, unknown, observed_federations)
                 VALUES ($1, $2, $3, $4, $5, (SELECT count(*) FROM federations))
                 ON CONFLICT (day) DO UPDATE SET observed_at = EXCLUDED.observed_at,
                     assets_msat = EXCLUDED.assets_msat, reporting = EXCLUDED.reporting,
                     unknown = EXCLUDED.unknown, observed_federations = EXCLUDED.observed_federations,
                     estimated = false
                 WHERE observer_daily_custody.estimated
                    OR observer_daily_custody.observed_at < EXCLUDED.observed_at",
                &[
                    &observed_at.date_naive(),
                    &observed_at,
                    &i64::try_from(assets.held.msats)?,
                    &i64::try_from(assets.reporting)?,
                    &i64::try_from(assets.unknown)?,
                ],
            )
            .await?;
        Ok(observed_at)
    }

    async fn estimate_custody_history(self) -> anyhow::Result<()> {
        loop {
            self.estimate_custody(Utc::now().date_naive()).await?;
            sleep(CUSTODY_SAMPLE_INTERVAL).await;
        }
    }

    /// Rebuilds unsampled past days in the window from today's balances
    async fn estimate_custody(&self, today: NaiveDate) -> anyhow::Result<()> {
        let last = today.pred_opt().context("Custody day out of range")?;
        let first = today
            .checked_sub_days(Days::new(u64::try_from(CUSTODY_HISTORY_DAYS)?))
            .context("Custody day out of range")?;

        let mut connection = self.connection().await?;
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let pending = query_value::<bool>(
            &transaction,
            "SELECT EXISTS (SELECT 1 FROM session_time_repairs
                            WHERE block_height = -1 OR attempted_at IS NOT NULL)",
            &[],
        )
        .await?;
        if pending {
            info!("Session times are being rebuilt; custody estimates wait for the next run");
            return Ok(());
        }
        let federations = query_federations(&transaction, None).await?;
        let mut metas = query_meta_observations(&transaction, None).await?;
        let legacy = wallet_assets(&transaction, None).await?;
        let mut flows = custody::daily_flows(&transaction, first).await?;
        let mut coverage =
            custody::session_coverage(&transaction, &federations, first, last).await?;
        let mut polled = HashMap::new();
        for module in self
            .modules
            .modules()
            .filter(|module| module.reports_assets())
        {
            polled.insert(
                module.kind().to_string(),
                module
                    .daily_balances(&transaction, &federations, first, last)
                    .await?,
            );
        }
        transaction.commit().await?;

        let sources = federations
            .iter()
            .map(|federation| {
                let id = federation.federation_id;
                let day_coverage = coverage.remove(&id).unwrap_or_default();
                custody::CustodySource {
                    balance: legacy.get(&id).copied().unwrap_or(Some(Amount::ZERO)),
                    polled: self.polled_balances(federation, &polled),
                    expiry: expiry_timestamp(metas.remove(&id).as_ref(), federation),
                    flows: flows.remove(&id).unwrap_or_default(),
                    active_days: day_coverage.active,
                    covered_days: day_coverage.covered,
                }
            })
            .collect::<Vec<_>>();
        let estimates = custody::estimate(&sources, first..=last)?;
        if estimates.inconsistent > 0 {
            let examples = estimates
                .examples
                .iter()
                .map(|example| {
                    format!(
                        "{} on {}: {} msat",
                        federations[example.source].federation_id, example.day, example.msats
                    )
                })
                .collect::<Vec<_>>();
            warn!(
                count = estimates.inconsistent,
                ?examples,
                "Custody rollback went below zero; those federations count as unknown on those days"
            );
        }
        let transaction = connection.transaction().await?;
        custody::store(&transaction, first..=last, &estimates.days).await?;
        transaction.commit().await?;
        debug!(days = estimates.days.len(), "Estimated custody history");
        Ok(())
    }

    /// What the federation's live-polled modules held at the end of each day:
    /// `None` without such a module, and only the days every one of them can
    /// show, so a module missing from this build leaves every day unknown
    fn polled_balances(
        &self,
        federation: &Federation,
        histories: &HashMap<String, HashMap<FederationId, BTreeMap<NaiveDate, Amount>>>,
    ) -> Option<BTreeMap<NaiveDate, Amount>> {
        let mut kinds = self.polled_custody_kinds(federation).into_iter();
        let history = |kind: String| {
            histories
                .get(&kind)
                .and_then(|federations| federations.get(&federation.federation_id))
                .cloned()
                .unwrap_or_default()
        };
        let mut total = history(kinds.next()?);
        for kind in kinds {
            let other = history(kind);
            total = total
                .into_iter()
                .filter_map(|(day, amount)| Some((day, amount.checked_add(*other.get(&day)?)?)))
                .collect();
        }
        Some(total)
    }

    /// Asset-only read: the list's grouping without activity, ratings or
    /// invites
    async fn active_assets(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
    ) -> anyhow::Result<list::ActiveAssets> {
        Ok(self.active_assets_at(health).await?.0)
    }

    /// Active assets with their snapshot's time, taken by the first statement;
    /// expiry is judged at that time
    async fn active_assets_at(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
    ) -> anyhow::Result<(list::ActiveAssets, chrono::DateTime<Utc>)> {
        let mut connection = self.connection().await?;
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let snapshot_at =
            query_value::<chrono::DateTime<Utc>>(&transaction, "SELECT statement_timestamp()", &[])
                .await?;
        let federations = query_federations(&transaction, None).await?;
        let legacy = covered_wallet_assets(&transaction, &federations, None, None).await?;
        let snapshots = query_asset_snapshots(&transaction, None).await?;
        let mut metas = query_meta_observations(&transaction, None).await?;
        transaction.commit().await?;
        drop(connection);

        let now = u64::try_from(snapshot_at.timestamp()).context("Snapshot before 1970")?;
        let rows = federations
            .iter()
            .map(|federation| {
                let group = list::group_for(
                    expiry_timestamp(metas.remove(&federation.federation_id).as_ref(), federation),
                    health
                        .get(&federation.federation_id)
                        .copied()
                        .unwrap_or(FederationHealth::Offline),
                    None,
                    now,
                );
                let deposits = match group {
                    list::FederationGroup::Active => {
                        self.combined_assets(federation, &legacy, &snapshots)?
                    }
                    _ => None,
                };
                Ok((group, deposits))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok((list::active_assets(rows)?, snapshot_at))
    }

    pub async fn start_backfill(
        &self,
        federation_id: FederationId,
        session_start: Option<i32>,
        session_end: Option<i32>,
    ) -> anyhow::Result<(i32, i32)> {
        use crate::error::ClientError;

        if session_start.is_some_and(|start| start < 0) || session_end.is_some_and(|end| end < 0) {
            return Err(ClientError::bad_request("Session indices are not negative").into());
        }
        self.ensure_observed(federation_id).await?;
        let Some(last_session) = query_value::<Option<i32>>(
            &self.connection().await?,
            "SELECT MAX(session_index) FROM sessions WHERE federation_id = $1",
            &[&federation_id.consensus_encode_to_vec()],
        )
        .await?
        else {
            return Err(ClientError::bad_request(format!(
                "Federation {federation_id} has no stored sessions to backfill"
            ))
            .into());
        };
        let session_start = session_start.unwrap_or(0);
        let session_end = session_end.unwrap_or(last_session).min(last_session);
        if session_start > session_end {
            return Err(ClientError::bad_request(format!(
                "session_start {session_start} is after session_end {session_end} (the last stored session is {last_session})"
            ))
            .into());
        }

        static RUNNING: std::sync::LazyLock<
            std::sync::Mutex<std::collections::HashSet<FederationId>>,
        > = std::sync::LazyLock::new(Default::default);
        struct Running(FederationId);
        impl Drop for Running {
            fn drop(&mut self) {
                RUNNING.lock().expect("not poisoned").remove(&self.0);
            }
        }
        if !RUNNING.lock().expect("not poisoned").insert(federation_id) {
            return Err(ClientError::unavailable(format!(
                "A backfill of federation {federation_id} is already running"
            ))
            .into());
        }
        let running = Running(federation_id);
        let worker = self.worker();
        self.task_group.spawn_cancellable(
            format!("backfill of {federation_id}"),
            async move {
                let _running = running;
                // A panic must not reach the task group.
                match futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(
                    worker.backfill_federation(federation_id, session_start, session_end),
                ))
                .await
                {
                    Ok(Ok(())) => info!("Backfill complete"),
                    Ok(Err(error)) => warn!("Backfill failed: {error:#}"),
                    Err(_) => warn!("Backfill panicked"),
                }
            }
            .instrument(info_span!(parent: None, "backfill", fed = %federation_id.to_prefix())),
        );
        Ok((session_start, session_end))
    }

    /// Reprocesses sessions in batches and repairs their read models.
    async fn backfill_federation(
        &self,
        federation_id: FederationId,
        session_start: i32,
        session_end: i32,
    ) -> anyhow::Result<()> {
        const BACKFILL_BATCH: i32 = 1000;

        let federation = self
            .get_federation(federation_id)
            .await?
            .with_context(|| format!("Federation {federation_id} is not observed"))?;
        let federation_bytes = federation_id.consensus_encode_to_vec();

        info!("Backfilling federation {federation_id}, sessions {session_start} to {session_end}");
        let decoders = self.modules.decoders_for_config(&federation.config);
        let mut batch_start = session_start;
        let mut processed = 0;
        loop {
            let batch_end = batch_start
                .saturating_add(BACKFILL_BATCH - 1)
                .min(session_end);
            let _permit = self.work_budget.acquire().await?;
            let mut connection = self.connection().await?;
            let dbtx = connection.transaction().await?;
            let rows = dbtx
                .query(
                    "SELECT * FROM sessions WHERE federation_id = $1 AND session_index BETWEEN $2 AND $3 ORDER BY session_index",
                    &[&federation_bytes, &batch_start, &batch_end],
                )
                .await
                .context("querying sessions for federation backfill")?;
            for row in rows {
                let outcome = db::SessionOutcome::try_from_row_with_decoders(&row, &decoders)?;
                self.process_session(
                    federation_id,
                    &federation.config,
                    outcome.session_index as u64,
                    outcome.data,
                    &dbtx,
                )
                .await?;
                processed += 1;
            }
            if batch_start == session_start || batch_end >= session_end {
                dbtx.execute(
                    "SELECT schedule_read_model_rebuild($1, $2)",
                    &[&federation_bytes, &session_start],
                )
                .await?;
            }
            dbtx.commit().await?;
            info!("Backfilled up to session {batch_end} ({processed} sessions)");

            if batch_end >= session_end {
                break;
            }
            batch_start = batch_end + 1;
        }
        Ok(())
    }
}

/// Sessions at least a threshold of guardians closed, so `await_block` answers
fn answerable_session_count(mut counts: Vec<u64>, guardians: usize) -> Option<u64> {
    if guardians == 0 {
        return None;
    }
    counts.sort_unstable_by(|a, b| b.cmp(a));
    counts
        .get(NumPeers::from(guardians).threshold() - 1)
        .copied()
}

/// Stores sessions in order while session counts let fetches ask ahead
async fn sync_sessions<Outcome, Count, Store>(
    gate: &SessionFetchGate,
    guardians: &[PeerId],
    session_count: impl Fn(PeerId) -> Count,
    mut sessions: impl Stream<Item = (u64, Outcome)> + Unpin,
    store: impl Fn(u64, Outcome) -> Store,
) -> anyhow::Result<()>
where
    Count: Future<Output = anyhow::Result<u64>>,
    Store: Future<Output = anyhow::Result<()>>,
{
    let store_in_order = async {
        let mut progress = SyncProgress::new("session", gate.next_to_store());
        while let Some((session_index, outcome)) = sessions.next().await {
            store(session_index, outcome).await?;
            gate.stored(session_index);
            progress.record(session_index);
        }
        unreachable!("Session stream should never end")
    };
    tokio::select! {
        result = store_in_order => result,
        never = follow_session_count(gate, guardians, session_count) => match never {},
    }
}

/// Asks each guardian at most once per session, using answers as they arrive
async fn follow_session_count<Count>(
    gate: &SessionFetchGate,
    guardians: &[PeerId],
    session_count: impl Fn(PeerId) -> Count,
) -> Infallible
where
    Count: Future<Output = anyhow::Result<u64>>,
{
    let mut idle = guardians.to_vec();
    let mut counts = BTreeMap::new();
    let mut answers = FuturesUnordered::new();
    let mut asked_for = None;
    loop {
        tokio::select! {
            next_session = gate.session_count_needed(asked_for) => {
                asked_for = Some(next_session);
                answers.extend(idle.drain(..).map(|peer_id| {
                    tokio::time::timeout(SESSION_COUNT_TIMEOUT, session_count(peer_id))
                        .map(move |answer| (peer_id, answer))
                }));
            }
            Some((peer_id, answer)) = answers.next() => {
                idle.push(peer_id);
                match answer {
                    Ok(Ok(count)) => {
                        counts.insert(peer_id, count);
                    }
                    Ok(Err(err)) => {
                        debug!(answering_peer = %peer_id, ?err, "Guardian session count request failed");
                        counts.remove(&peer_id);
                    }
                    Err(_) => {
                        debug!(answering_peer = %peer_id, "Guardian session count request timed out");
                        counts.remove(&peer_id);
                    }
                }
                if let Some(session_count) =
                    answerable_session_count(counts.values().copied().collect(), guardians.len())
                {
                    gate.report_session_count(session_count);
                }
            }
        }
    }
}

#[derive(Clone)]
struct SessionFetchGate(Arc<SessionFetchGateState>);

struct SessionFetchGateState {
    failing: AtomicBool,
    next_to_store: AtomicU64,
    session_count: AtomicU64,
    changed: Notify,
}

impl SessionFetchGate {
    fn new(next_to_store: u64) -> Self {
        Self(Arc::new(SessionFetchGateState {
            failing: AtomicBool::new(false),
            next_to_store: AtomicU64::new(next_to_store),
            session_count: AtomicU64::new(next_to_store),
            changed: Notify::new(),
        }))
    }

    /// Returns once the session is next, or closed while fetches succeed
    async fn wait_turn(&self, session_index: u64) {
        loop {
            let changed = self.0.changed.notified();
            if self.0.next_to_store.load(Ordering::SeqCst) >= session_index
                || (!self.0.failing.load(Ordering::SeqCst)
                    && session_index < self.0.session_count.load(Ordering::SeqCst))
            {
                return;
            }
            changed.await;
        }
    }

    fn next_to_store(&self) -> u64 {
        self.0.next_to_store.load(Ordering::SeqCst)
    }

    /// Returns the next session once it is unasked and not known to be closed
    async fn session_count_needed(&self, asked_for: Option<u64>) -> u64 {
        loop {
            let changed = self.0.changed.notified();
            let next_session = self.next_to_store();
            if asked_for != Some(next_session)
                && next_session >= self.0.session_count.load(Ordering::SeqCst)
            {
                return next_session;
            }
            changed.await;
        }
    }

    fn report_session_count(&self, session_count: u64) {
        let known = self
            .0
            .session_count
            .fetch_max(session_count, Ordering::SeqCst);
        if session_count > known {
            debug!(session_count, "Guardians closed more sessions");
            self.0.changed.notify_waiters();
        }
    }

    fn record(&self, succeeded: bool) {
        let was_failing = self.0.failing.swap(!succeeded, Ordering::SeqCst);
        if was_failing && succeeded {
            self.0.changed.notify_waiters();
        }
    }

    fn stored(&self, session_index: u64) {
        self.0
            .next_to_store
            .store(session_index + 1, Ordering::SeqCst);
        self.0.changed.notify_waiters();
    }
}

pub(super) struct SyncProgress {
    unit: &'static str,
    logged_at: Instant,
    logged_position: u64,
}

impl SyncProgress {
    pub(super) fn new(unit: &'static str, position: u64) -> Self {
        SyncProgress {
            unit,
            logged_at: Instant::now(),
            logged_position: position,
        }
    }

    pub(super) fn record(&mut self, position: u64) {
        let elapsed = self.logged_at.elapsed();
        if elapsed < Duration::from_secs(5) {
            return;
        }
        let unit = self.unit;
        let synced = position.saturating_sub(self.logged_position);
        let rate = synced as f64 / elapsed.as_secs_f64();
        info!("Synced up to {unit} {position}, processed {synced} {unit}s at a rate of {rate:.2} {unit}s/s");
        self.logged_at = Instant::now();
        self.logged_position = position;
    }
}

fn summary_or_default<S: Default>(kind: &str, item: &str, summary: Option<anyhow::Result<S>>) -> S {
    match summary {
        Some(Ok(summary)) => summary,
        Some(Err(error)) => {
            warn!("Storing a {kind} {item} without its summary: {error:#}");
            S::default()
        }
        None => {
            warn!("Transaction {item} of kind {kind}. Not implemented.");
            S::default()
        }
    }
}

pub(super) async fn insert_input_details(
    dbtx: &Transaction<'_>,
    federation_id: FederationId,
    txid: TransactionId,
    in_index: usize,
    kind: &str,
    details: &serde_json::Value,
) -> anyhow::Result<()> {
    dbtx.execute(
        "INSERT INTO transaction_input_details VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[
            &federation_id.consensus_encode_to_vec(),
            &txid.consensus_encode_to_vec(),
            &(in_index as i32),
            &kind,
            details,
        ],
    )
    .await?;
    Ok(())
}

pub(super) async fn insert_output_details(
    dbtx: &Transaction<'_>,
    federation_id: FederationId,
    txid: TransactionId,
    out_index: usize,
    kind: &str,
    details: &serde_json::Value,
) -> anyhow::Result<()> {
    dbtx.execute(
        "INSERT INTO transaction_output_details VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[
            &federation_id.consensus_encode_to_vec(),
            &txid.consensus_encode_to_vec(),
            &(out_index as i32),
            &kind,
            details,
        ],
    )
    .await?;
    Ok(())
}

pub(super) struct CiPosition {
    pub(super) federation_id: FederationId,
    pub(super) session_index: u64,
    pub(super) item_index: u64,
    pub(super) peer: PeerId,
}

pub(super) async fn insert_consensus_item(
    dbtx: &Transaction<'_>,
    at: &CiPosition,
    kind: &str,
    data: &serde_json::Value,
) -> anyhow::Result<()> {
    dbtx.execute(
        "INSERT INTO consensus_items VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
        &[
            &at.federation_id.consensus_encode_to_vec(),
            &(at.session_index as i32),
            &(at.item_index as i32),
            &(at.peer.to_usize() as i32),
            &kind,
            data,
        ],
    )
    .await?;
    Ok(())
}

pub(super) async fn insert_block_height_vote(
    dbtx: &Transaction<'_>,
    at: &CiPosition,
    height: u32,
) -> anyhow::Result<bool> {
    let Ok(height) = i32::try_from(height) else {
        return Ok(false);
    };
    dbtx.execute(
        "INSERT INTO block_height_votes VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[
            &at.federation_id.consensus_encode_to_vec(),
            &(at.session_index as i32),
            &(at.item_index as i32),
            &(at.peer.to_usize() as i32),
            &height,
        ],
    )
    .await?;
    Ok(true)
}

pub(super) async fn insert_unix_time_vote(
    dbtx: &Transaction<'_>,
    at: &CiPosition,
    module_instance_id: ModuleInstanceId,
    time: u64,
) -> anyhow::Result<bool> {
    let Ok(time) = i64::try_from(time) else {
        return Ok(false);
    };
    let changed = dbtx
        .execute(
            "INSERT INTO unix_time_votes
            (federation_id, session_index, item_index, proposer, time_vote, module_instance_id, time_vote_ceiling)
          SELECT $1, $2, $3, $4, $5, $6, time_vote_ceiling FROM sessions
          WHERE federation_id = $1 AND session_index = $2 AND $5::bigint BETWEEN 1231006505 AND time_vote_ceiling
         ON CONFLICT (federation_id, session_index, item_index) DO UPDATE
         SET module_instance_id = EXCLUDED.module_instance_id
         WHERE unix_time_votes.module_instance_id = -1",
            &[
                &at.federation_id.consensus_encode_to_vec(),
                &(at.session_index as i32),
                &(at.item_index as i32),
                &(at.peer.to_usize() as i32),
                &time,
                &i32::from(module_instance_id),
            ],
        )
        .await?;
    Ok(changed != 0)
}

/// The 404 of a federation id that isn't observed
fn not_observed(federation_id: FederationId) -> anyhow::Error {
    crate::error::ClientError::not_found(format!("Federation {federation_id} is not observed"))
        .into()
}

/// Latest observed meta, else the config's
fn expiry_timestamp(meta: Option<&MetaFields>, federation: &Federation) -> Option<u64> {
    meta.and_then(|meta| meta.get_as::<u64>("federation_expiry_timestamp"))
        .or_else(|| {
            federation
                .config
                .global
                .meta
                .get("federation_expiry_timestamp")
                .and_then(|value| value.parse().ok())
        })
}

/// What each federation's wallet holds: all peg-ins minus all peg-outs, read
/// in one statement with whether any wallet amount is unresolved. An
/// incomplete or negative net is unknown (`None`) and leaves the other
/// federations unaffected.
async fn wallet_assets(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<FederationId, Option<Amount>>> {
    let mut assets = HashMap::new();
    let mut incomplete = 0_usize;
    let mut invalid = 0_usize;
    let mut examples = Vec::new();
    for row in client
        .query(
            "SELECT ft.federation_id, ft.wallet_in_msat - ft.wallet_out_msat,
                    EXISTS (SELECT 1 FROM transaction_inputs ti
                            WHERE ti.federation_id = ft.federation_id AND ti.kind = 'wallet'
                              AND ti.amount_msat IS NULL)
                    OR EXISTS (SELECT 1 FROM transaction_outputs t_o
                               WHERE t_o.federation_id = ft.federation_id AND t_o.kind = 'wallet'
                                 AND t_o.amount_msat IS NULL)
             FROM federation_totals ft
             WHERE $1::bytea IS NULL OR ft.federation_id = $1",
            &[&federation_filter(only)],
        )
        .await?
    {
        let federation_id = federation_id_from_db(&row.get::<_, Vec<u8>>(0))?;
        if row.get::<_, bool>(2) {
            incomplete += 1;
            assets.insert(federation_id, None);
            continue;
        }
        let net = row.get::<_, i64>(1);
        let amount = u64::try_from(net).ok().map(Amount::from_msats);
        if amount.is_none() {
            invalid += 1;
            if examples.len() < MAX_INVALID_LEDGER_EXAMPLES {
                examples.push(format!("{federation_id}: {net} msat"));
            }
        }
        assets.insert(federation_id, amount);
    }
    if invalid > 0 {
        warn!(
            count = invalid,
            ?examples,
            "Negative wallet ledger balance; those federations count as unknown"
        );
    }
    if incomplete > 0 {
        debug!(
            count = incomplete,
            "Wallet amounts not resolved yet; those federations count as unknown"
        );
    }
    Ok(assets)
}

async fn read_only_tx(
    connection: &mut deadpool_postgres::Object,
) -> anyhow::Result<Transaction<'_>> {
    Ok(connection
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?)
}

fn classify_federation(
    federation: &Federation,
    meta: Option<&MetaFields>,
    health_map: &BTreeMap<FederationId, FederationHealth>,
    silent: &HashMap<FederationId, list::Silence>,
    now: u64,
) -> (FederationHealth, bool, list::FederationGroup) {
    let id = federation.federation_id;
    let expiry = expiry_timestamp(meta, federation);
    let health = health_map
        .get(&id)
        .copied()
        .unwrap_or(FederationHealth::Offline);
    let presumed = list::presumed_shut_down_since(expiry, health, silent.get(&id).copied(), now);
    (
        health,
        presumed.is_some(),
        list::group_for(expiry, health, presumed, now),
    )
}

async fn query_federations(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<Vec<db::Federation>> {
    query(
        client,
        "SELECT * FROM federations WHERE $1::bytea IS NULL OR federation_id = $1",
        &[&federation_filter(only)],
    )
    .await
}

async fn query_meta_observations(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<FederationId, MetaFields>> {
    client
        .query(
            "SELECT federation_id, data FROM federation_observations
             WHERE kind = 'meta' AND ($1::bytea IS NULL OR federation_id = $1)",
            &[&federation_filter(only)],
        )
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                federation_id_from_db(&row.get::<_, Vec<u8>>(0))?,
                serde_json::from_value::<MetaFields>(row.get(1))?,
            ))
        })
        .collect()
}

async fn query_asset_snapshots(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<(FederationId, String), Amount>> {
    client
        .query(
            "SELECT federation_id, kind, data FROM federation_observations
             WHERE kind LIKE 'assets:%' AND observed_at >= now() - INTERVAL '5 minutes'
               AND ($1::bytea IS NULL OR federation_id = $1)",
            &[&federation_filter(only)],
        )
        .await?
        .into_iter()
        .map(|row| {
            let value: serde_json::Value = row.get(2);
            Ok((
                (
                    federation_id_from_db(&row.get::<_, Vec<u8>>(0))?,
                    row.get(1),
                ),
                Amount::from_msats(value.as_u64().context("Invalid asset snapshot")?),
            ))
        })
        .collect()
}

/// Wallet ledger balances gated on contiguous session ingestion reaching
/// guardian-reported session counts, less `LIVE_SESSION_LAG` once a session is
/// stored. Without `health`, every federation needs fresh guardian health
/// (within 5 minutes); with `health`, offline federations must fully reach
/// their last quorum report, if any.
async fn covered_wallet_assets(
    client: &impl GenericClient,
    federations: &[Federation],
    only: Option<FederationId>,
    health: Option<&BTreeMap<FederationId, FederationHealth>>,
) -> anyhow::Result<HashMap<FederationId, Option<Amount>>> {
    let legacy = wallet_assets(client, only).await?;
    let ingested = custody::session_ingestion(client, only).await?;
    let recent =
        custody::guardian_sessions(client, federations, Some(LIVE_GUARDIAN_LOOKBACK_MINUTES))
            .await?;
    let offline_feds = health
        .map(|health| {
            federations
                .iter()
                .filter(|federation| {
                    health
                        .get(&federation.federation_id)
                        .copied()
                        .unwrap_or(FederationHealth::Offline)
                        == FederationHealth::Offline
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let offline_last = if offline_feds.is_empty() {
        HashMap::new()
    } else {
        custody::guardian_sessions(client, &offline_feds, None).await?
    };

    let mut covered = HashMap::with_capacity(federations.len());
    for federation in federations {
        let id = federation.federation_id;
        let Some(stored) = ingested.get(&id).copied().flatten() else {
            covered.insert(id, None);
            continue;
        };
        let is_covered = match health {
            Some(health)
                if health
                    .get(&id)
                    .copied()
                    .unwrap_or(FederationHealth::Offline)
                    == FederationHealth::Offline =>
            {
                offline_last
                    .get(&id)
                    .is_some_and(|&reported| stored >= reported)
            }
            _ => {
                let lag = if stored > 0 { LIVE_SESSION_LAG } else { 0 };
                recent
                    .get(&id)
                    .is_some_and(|&reported| stored.saturating_add(lag) >= reported)
            }
        };
        if !is_covered {
            covered.insert(id, None);
            continue;
        }
        covered.insert(id, legacy.get(&id).copied().unwrap_or(Some(Amount::ZERO)));
    }
    Ok(covered)
}

/// Latest observed meta field, else the config's
fn meta_field(meta: Option<&MetaFields>, federation: &Federation, key: &str) -> Option<String> {
    meta.and_then(|meta| meta.get_as::<String>(key))
        .or_else(|| federation.config.global.meta.get(key).cloned())
}

/// A federation filter as a query parameter; NULL keeps every federation
pub(crate) fn federation_filter(only: Option<FederationId>) -> Option<Vec<u8>> {
    only.map(|federation_id| federation_id.consensus_encode_to_vec())
}

/// Silence of offline federations not yet past their announced expiry
async fn silent_offline(
    client: &impl GenericClient,
    federations: &[Federation],
    health: &BTreeMap<FederationId, FederationHealth>,
    metas: &HashMap<FederationId, MetaFields>,
    now: u64,
    lookback: Duration,
) -> anyhow::Result<HashMap<FederationId, list::Silence>> {
    let offline = federations
        .iter()
        .filter(|federation| {
            health
                .get(&federation.federation_id)
                .copied()
                .unwrap_or(FederationHealth::Offline)
                == FederationHealth::Offline
                && expiry_timestamp(metas.get(&federation.federation_id), federation)
                    .is_none_or(|expiry| expiry > now)
        })
        .map(|federation| federation.federation_id)
        .collect::<Vec<_>>();
    crate::federation::guardians::silence(client, &offline, now, lookback).await
}

pub(crate) fn federation_id_from_db(bytes: &[u8]) -> anyhow::Result<FederationId> {
    Ok(FederationId::consensus_decode_whole(
        bytes,
        &Default::default(),
    )?)
}

/// First and last dated sessions for the requested federations. The caller
/// bounds `federation_ids`; each lookup is bounded by `LIMIT 1` and uses
/// `session_times_federation_estimated`.
async fn federation_session_ranges(
    connection: &impl GenericClient,
    federation_ids: &[Vec<u8>],
) -> anyhow::Result<HashMap<FederationId, (Option<u64>, Option<u64>)>> {
    #[derive(Debug, FromRow)]
    struct SessionRangeRow {
        federation_id: Vec<u8>,
        first_session_timestamp: Option<i64>,
        last_session_timestamp: Option<i64>,
    }

    query::<SessionRangeRow>(
        connection,
        "SELECT requested.federation_id,
                (SELECT EXTRACT(EPOCH FROM st.estimated_session_timestamp)::BIGINT
                 FROM session_times st
                 WHERE st.federation_id = requested.federation_id
                   AND st.estimated_session_timestamp IS NOT NULL
                 ORDER BY st.estimated_session_timestamp ASC
                 LIMIT 1) AS first_session_timestamp,
                (SELECT EXTRACT(EPOCH FROM st.estimated_session_timestamp)::BIGINT
                 FROM session_times st
                 WHERE st.federation_id = requested.federation_id
                   AND st.estimated_session_timestamp IS NOT NULL
                 ORDER BY st.estimated_session_timestamp DESC
                 LIMIT 1) AS last_session_timestamp
         FROM UNNEST($1::BYTEA[]) AS requested(federation_id)",
        &[&federation_ids],
    )
    .await?
    .into_iter()
    .map(|row| {
        let federation_id = federation_id_from_db(&row.federation_id)?;
        let invalid = row.first_session_timestamp.is_some_and(|value| value < 0)
            || row.last_session_timestamp.is_some_and(|value| value < 0);
        let range = if invalid {
            warn!(
                %federation_id,
                first_session_timestamp = ?row.first_session_timestamp,
                last_session_timestamp = ?row.last_session_timestamp,
                "Ignoring session range with a timestamp before the Unix epoch"
            );
            (None, None)
        } else {
            (
                row.first_session_timestamp.map(|value| {
                    u64::try_from(value).expect("negative session timestamps handled above")
                }),
                row.last_session_timestamp.map(|value| {
                    u64::try_from(value).expect("negative session timestamps handled above")
                }),
            )
        };
        Ok((federation_id, range))
    })
    .collect()
}

fn last_n_day_iter(now: NaiveDate, days: u32) -> impl Iterator<Item = NaiveDate> {
    (0..days)
        .rev()
        .map(move |day| now - chrono::Duration::days(day as i64))
}

/// Rewrites the seeded block times in UTC and asks for the session times
/// dated from them to be rebuilt.
///
/// Before v16 the seed ran on connections that followed the database server's
/// TimeZone, so on a server outside UTC its `to_timestamp(..)` values were
/// stored in local time. Block times fetched later were always UTC.
pub(crate) async fn repair_seeded_block_times(
    transaction: &tokio_postgres::Transaction<'_>,
) -> anyhow::Result<()> {
    transaction
        .batch_execute(
            "SET LOCAL TimeZone = 'UTC';
             CREATE TEMP TABLE seeded_block_times (LIKE block_times) ON COMMIT DROP;",
        )
        .await?;
    transaction
        .batch_execute(&SEEDED_BLOCK_TIMES.replace(
            "INSERT INTO block_times ",
            "INSERT INTO seeded_block_times ",
        ))
        .await?;
    let repaired = transaction
        .execute(
            "WITH repaired AS (
                 UPDATE block_times b SET timestamp = s.timestamp
                 FROM seeded_block_times s
                 WHERE b.block_height = s.block_height AND b.timestamp <> s.timestamp
                 RETURNING b.block_height
             )
             SELECT schedule_read_model_rebuild(st.federation_id, MIN(st.session_index))
             FROM session_times st
             JOIN repaired r USING (block_height)
             GROUP BY st.federation_id",
            &[],
        )
        .await?;
    info!("Rebuilding session times of {repaired} federations after correcting seeded block times");
    Ok(())
}

#[cfg(test)]
#[path = "observer/block_time_seed_tests.rs"]
mod block_time_seed_tests;
#[cfg(test)]
#[path = "observer/session_range_tests.rs"]
mod session_range_tests;

#[cfg(test)]
mod tests {
    use crate::federation::observer::{last_n_day_iter, summary_or_default};
    use crate::module::{InputSummary, OutputSummary};

    #[test]
    fn unsummarizable_items_are_stored_without_summary() {
        let input: InputSummary = summary_or_default(
            "mint",
            "input",
            Some(Err(anyhow::anyhow!("Unsupported mint input version"))),
        );
        assert!(input.amount_msat.is_none() && input.details.is_none());
        let output: OutputSummary = summary_or_default("unknown", "output", None);
        assert!(output.amount_msat.is_none() && output.ln_contract.is_none());
        let known = summary_or_default(
            "mint",
            "output",
            Some(Ok(OutputSummary {
                amount_msat: Some(1000),
                ..Default::default()
            })),
        );
        assert_eq!(known.amount_msat, Some(1000));
    }

    #[test]
    fn test_day_iter() {
        let now = chrono::offset::Utc::now().date_naive();
        let days = 7;
        let last_7_days = last_n_day_iter(now, days).collect::<Vec<_>>();
        assert_eq!(last_7_days.len(), days as usize);
        assert_eq!(last_7_days[6], now);
        assert_eq!(last_7_days[0], now - chrono::Duration::days(6));
    }
}
