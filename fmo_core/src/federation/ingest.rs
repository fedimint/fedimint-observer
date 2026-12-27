//! Collection: session sync, backfill and block times.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use chrono::DateTime;
use deadpool_postgres::{GenericClient, Transaction};
use fedimint_api_client::api::FederationApiExt;
use fedimint_core::config::{ClientConfig, FederationId};
use fedimint_core::core::DynModuleConsensusItem;
use fedimint_core::encoding::Encodable;
use fedimint_core::endpoint_constants::SESSION_COUNT_ENDPOINT;
use fedimint_core::epoch::ConsensusItem;
use fedimint_core::module::ApiRequestErased;
use fedimint_core::session_outcome::SessionOutcome;
use fedimint_core::util::backoff_util::background_backoff;
use fedimint_core::util::retry;
use fedimint_core::{NumPeers, PeerId};
use futures::stream::FuturesUnordered;
use futures::{FutureExt, Stream, StreamExt};
use tokio::sync::Notify;
use tokio::time::sleep;
use tracing::{debug, info, info_span, warn, Instrument};

use crate::federation::instance_to_kind;
use crate::federation::observer::FederationObserver;
use crate::store::db::{self, Federation};
use crate::store::rows::{
    insert_block_height_vote, insert_consensus_item, insert_input_details, insert_output_details,
    insert_unix_time_vote, CiPosition,
};
use crate::util::{query_value, SyncProgress};

const SESSION_FETCH_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(90);
pub(super) const SESSION_COUNT_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const MAX_SESSION_FETCHES: usize = 32;

impl FederationObserver {
    pub(super) async fn register_unix_time_clock(
        &self,
        federation: &Federation,
    ) -> anyhow::Result<()> {
        let decoders = self.modules().decoders_for_config(&federation.config);
        let mut selected = None;
        let mut sources = 0;
        for (&instance, cfg) in &federation.config.modules {
            let Some(module) = self.modules().get(cfg.kind.as_str()) else {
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

    pub(super) async fn fetch_block_times(self) {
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
        let esplora_client = self.esplora();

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

    pub(super) async fn observe_federation_history(
        &self,
        federation_id: FederationId,
        config: ClientConfig,
    ) -> anyhow::Result<()> {
        let decoders = self.modules().decoders_for_config(&config);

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
        self.projector_wakeups().wake(federation_id);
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
                self.modules()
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
                self.modules()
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
        let Some(module) = self.modules().get(&kind) else {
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
        self.task_group().spawn_cancellable(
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
        let decoders = self.modules().decoders_for_config(&federation.config);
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
pub(super) fn answerable_session_count(mut counts: Vec<u64>, guardians: usize) -> Option<u64> {
    if guardians == 0 {
        return None;
    }
    counts.sort_unstable_by(|a, b| b.cmp(a));
    counts
        .get(NumPeers::from(guardians).threshold() - 1)
        .copied()
}

/// Stores sessions in order while session counts let fetches ask ahead
pub(super) async fn sync_sessions<Outcome, Count, Store>(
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
pub(super) struct SessionFetchGate(Arc<SessionFetchGateState>);

struct SessionFetchGateState {
    failing: AtomicBool,
    next_to_store: AtomicU64,
    session_count: AtomicU64,
    changed: Notify,
}

impl SessionFetchGate {
    pub(super) fn new(next_to_store: u64) -> Self {
        Self(Arc::new(SessionFetchGateState {
            failing: AtomicBool::new(false),
            next_to_store: AtomicU64::new(next_to_store),
            session_count: AtomicU64::new(next_to_store),
            changed: Notify::new(),
        }))
    }

    /// Returns once the session is next, or closed while fetches succeed
    pub(super) async fn wait_turn(&self, session_index: u64) {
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

    pub(super) fn next_to_store(&self) -> u64 {
        self.0.next_to_store.load(Ordering::SeqCst)
    }

    /// Returns the next session once it is unasked and not known to be closed
    pub(super) async fn session_count_needed(&self, asked_for: Option<u64>) -> u64 {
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

    pub(super) fn report_session_count(&self, session_count: u64) {
        let known = self
            .0
            .session_count
            .fetch_max(session_count, Ordering::SeqCst);
        if session_count > known {
            debug!(session_count, "Guardians closed more sessions");
            self.0.changed.notify_waiters();
        }
    }

    pub(super) fn record(&self, succeeded: bool) {
        let was_failing = self.0.failing.swap(!succeeded, Ordering::SeqCst);
        if was_failing && succeeded {
            self.0.changed.notify_waiters();
        }
    }

    pub(super) fn stored(&self, session_index: u64) {
        self.0
            .next_to_store
            .store(session_index + 1, Ordering::SeqCst);
        self.0.changed.notify_waiters();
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

#[cfg(test)]
mod tests {
    use crate::federation::ingest::summary_or_default;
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
}
