//! Wiring: pools, guardian clients, tasks and the observed federations.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context};
use deadpool_postgres::GenericClient;
use fedimint_connectors::ConnectorRegistry;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::{Decodable, Encodable};
use fedimint_core::invite_code::InviteCode;
use fedimint_core::task::TaskGroup;
use fedimint_core::PeerId;
use subtle::ConstantTimeEq;
use tracing::{info, info_span, warn, Instrument};

use crate::config::FederationConfigCache;
use crate::federation::activity_metadata;
use crate::federation::api_clients::{ApiClients, ApiLimits, LookupClass};
use crate::federation::projector::ProjectorWakeups;
use crate::guardian_api::ApiPeers;
use crate::module::{ModuleRegistry, Services};
use crate::source::SourceRegistry;
use crate::store::db::{self, Federation};
use crate::store::rows::federation_filter;
use crate::store::schema::CORE_MIGRATIONS;
use crate::task::supervise;
use crate::util::{query, query_opt, query_value};

const ESPLORA_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const GUARDIAN_ENDPOINT_REFRESH_BATCH_SIZE: i64 = 128;
const MAX_GUARDIAN_ENDPOINT_STARTUP_BATCHES: usize = 32;

#[cfg(test)]
#[path = "observer_tests.rs"]
mod endpoint_restore_tests;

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

pub(super) async fn query_federations(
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
    sources: SourceRegistry,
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
        sources: SourceRegistry,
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
            sources,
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
        slf.spawn_source_tasks();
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

    /// An observer over `pool` that runs no background tasks
    #[cfg(test)]
    pub(crate) async fn for_tests(
        pool: deadpool_postgres::Pool,
        sources: SourceRegistry,
    ) -> anyhow::Result<FederationObserver> {
        let connectors = ConnectorRegistry::build_from_testing_defaults()
            .bind()
            .await?;
        Ok(FederationObserver {
            worker_pool: pool.clone(),
            connection_pool: pool,
            worker_lease: None,
            worker_epoch: Some(1),
            work_budget: Arc::new(tokio::sync::Semaphore::new(1)),
            external_io: Arc::new(tokio::sync::Semaphore::new(1)),
            work_notifications: Default::default(),
            health_retention_days: 0,
            admin_auth: String::new(),
            esplora: esplora_client::Builder::new("http://127.0.0.1:9").build_async()?,
            task_group: TaskGroup::default(),
            api_clients: Arc::new(std::sync::Mutex::new(ApiClients::new(
                &connectors,
                ApiLimits::default(),
            ))),
            connectors,
            federation_config_cache: Default::default(),
            guardian_endpoints: Default::default(),
            guardian_endpoint_revision: Default::default(),
            modules: ModuleRegistry::new(Vec::new())?,
            sources,
            projector_wakeups: Default::default(),
            nostr_pool: Default::default(),
            spawned_federations: Default::default(),
        })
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

    pub fn sources(&self) -> &SourceRegistry {
        &self.sources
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

    pub(crate) async fn connection(&self) -> anyhow::Result<deadpool_postgres::Object> {
        Ok(self.connection_pool.get().await?)
    }

    pub async fn list_federations(&self) -> anyhow::Result<Vec<db::Federation>> {
        self.federations(None).await
    }

    pub(super) async fn federations(
        &self,
        only: Option<FederationId>,
    ) -> anyhow::Result<Vec<db::Federation>> {
        query_federations(&self.connection().await?, only).await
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
}

/// The 404 of a federation id that isn't observed
pub(super) fn not_observed(federation_id: FederationId) -> anyhow::Error {
    crate::error::ClientError::not_found(format!("Federation {federation_id} is not observed"))
        .into()
}
