use std::sync::Arc;
use std::time::Duration;

use fedimint_core::config::ClientModuleConfig;
use fedimint_core::core::{Decoder, DynInput, DynModuleConsensusItem, DynOutput, ModuleKind};
use fedimint_core::encoding::{DynRawFallback, Encodable};
use fedimint_core::epoch::ConsensusItem;
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::module::{CommonModuleInit, ModuleConsensusVersion};
use fedimint_core::session_outcome::{AcceptedItem, SessionOutcome};
use fedimint_core::PeerId;
use fedimint_wallet_common::{WalletCommonInit, WalletConsensusItem};

use super::{endpoint_test_config, endpoint_test_observer};
use crate::federation::db::Federation;
use crate::federation::observer::FederationObserver;
use crate::module::{InputSummary, ModuleRegistry, ObserverModule, OutputSummary};

const CLOCK_KIND: ModuleKind = ModuleKind::from_static_str("test_clock");
const SELECTED_TIME: u32 = 1_704_067_200;
const OTHER_TIME: u32 = SELECTED_TIME + 2 * 86_400;

// Reuse the wallet codec to encode test votes in real stored session outcomes.
struct Clock;

impl ObserverModule for Clock {
    fn kind(&self) -> ModuleKind {
        CLOCK_KIND
    }

    fn decoder(&self) -> Decoder {
        WalletCommonInit::decoder()
    }

    fn summarize_input(&self, _input: &DynInput) -> anyhow::Result<InputSummary> {
        anyhow::bail!("a clock has no inputs")
    }

    fn summarize_output(&self, _output: &DynOutput) -> anyhow::Result<OutputSummary> {
        anyhow::bail!("a clock has no outputs")
    }

    fn summarize_ci(&self, _ci: &DynModuleConsensusItem) -> Option<serde_json::Value> {
        None
    }

    fn unix_time_vote(&self, ci: &DynModuleConsensusItem) -> Option<u64> {
        match ci.as_any().downcast_ref::<WalletConsensusItem>()? {
            WalletConsensusItem::BlockCount(seconds) => Some(u64::from(*seconds)),
            _ => None,
        }
    }

    fn unix_time_voters(
        &self,
        _config: &ClientModuleConfig,
        _decoders: &ModuleDecoderRegistry,
    ) -> anyhow::Result<Option<Vec<PeerId>>> {
        Ok(Some((0..4).map(PeerId::from).collect()))
    }
}

fn federation(id: u8, instances: &[u16]) -> anyhow::Result<Federation> {
    let (_, mut config, _, _, _) = endpoint_test_config();
    for &instance in instances {
        config.modules.insert(
            instance,
            ClientModuleConfig {
                kind: CLOCK_KIND,
                version: ModuleConsensusVersion::new(0, 0),
                config: DynRawFallback::Raw {
                    module_instance_id: instance,
                    raw: Vec::new(),
                },
            },
        );
    }
    Ok(Federation {
        federation_id: format!("{id:064x}").parse()?,
        config,
    })
}

async fn seed_pre_upgrade_clock(
    db: &mut deadpool_postgres::Object,
    federation: &Federation,
    clocks: &[(u16, u32)],
) -> anyhow::Result<()> {
    let tx = db.transaction().await?;
    let fed = federation.federation_id.consensus_encode_to_vec();
    tx.execute(
        "INSERT INTO federations VALUES ($1, $2)",
        &[&fed, &federation.config.consensus_encode_to_vec()],
    )
    .await?;
    let mut items = Vec::new();
    let mut votes = Vec::new();
    for &(instance, time) in clocks {
        for peer in 0_u16..3 {
            let vote = time + u32::from(peer) * 60;
            items.push(AcceptedItem {
                peer: peer.into(),
                item: ConsensusItem::Module(DynModuleConsensusItem::from_typed(
                    instance,
                    WalletConsensusItem::BlockCount(vote),
                )),
            });
            votes.push((i32::from(peer), i64::from(vote)));
        }
    }
    for (session, outcome) in [
        (0_i32, SessionOutcome { items }),
        (1, SessionOutcome { items: Vec::new() }),
    ] {
        tx.execute(
            "INSERT INTO sessions VALUES ($1, $2, $3)",
            &[&fed, &session, &outcome.consensus_encode_to_vec()],
        )
        .await?;
    }
    for (item, (peer, vote)) in votes.into_iter().enumerate() {
        tx.execute(
            "INSERT INTO unix_time_votes VALUES ($1, 0, $2, $3, $4)",
            &[&fed, &(item as i32), &peer, &vote],
        )
        .await?;
    }
    tx.execute("SELECT record_new_session($1, 0)", &[&fed])
        .await?;
    tx.execute("SELECT record_new_session($1, 1)", &[&fed])
        .await?;
    tx.execute(
        "INSERT INTO module_cursors (module_kind, federation_id, next_session) VALUES ($1, $2, 2)",
        &[&CLOCK_KIND.as_str(), &fed],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn timestamps(
    observer: &FederationObserver,
    federation: &Federation,
) -> anyhow::Result<Vec<Option<i64>>> {
    let fed = federation.federation_id.consensus_encode_to_vec();
    Ok(observer
        .connection()
        .await?
        .query(
            "SELECT EXTRACT(EPOCH FROM estimated_session_timestamp)::bigint
             FROM session_times WHERE federation_id = $1 ORDER BY session_index",
            &[&fed],
        )
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_clock_registration_repairs_populated_upgrades() -> anyhow::Result<()> {
    let database = std::env::var("FMO_WORK_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    let single = federation(1, &[5])?;
    let multiple = federation(2, &[5, 6])?;
    let mut db = pool.get().await?;
    // v12 creates separate module schemas even with a private search_path.
    // Namespace those two schemas too, so a repeat or concurrent run starts
    // clean.
    let backend: i32 = db.query_one("SELECT pg_backend_pid()", &[]).await?.get(0);
    let schema = format!("fmo_test_clock_upgrade_{backend}");
    let wallet_schema = format!("{schema}_wallet");
    let ln_schema = format!("{schema}_ln");
    db.batch_execute(&format!(
        "CREATE SCHEMA {schema}; SET search_path TO {schema}"
    ))
    .await?;
    const CLOCK_VERSION: usize = 14;
    let migrations = super::super::CORE_MIGRATIONS;
    for migration in &migrations[..CLOCK_VERSION] {
        let tx = db.transaction().await?;
        tx.batch_execute(
            &migration
                .replace("fmo_wallet", &wallet_schema)
                .replace("fmo_ln", &ln_schema),
        )
        .await?;
        tx.commit().await?;
    }
    seed_pre_upgrade_clock(&mut db, &single, &[(5, SELECTED_TIME)]).await?;
    seed_pre_upgrade_clock(&mut db, &multiple, &[(5, SELECTED_TIME), (6, OTHER_TIME)]).await?;
    let tx = db.transaction().await?;
    tx.batch_execute(migrations[CLOCK_VERSION]).await?;
    tx.commit().await?;
    drop(db);

    // Model a worker that upgraded and ran its migration repairs without a
    // clock observer. Both projectors were already caught up before upgrading.
    let mut observer = endpoint_test_observer(pool.clone()).await?;
    observer.register_unix_time_clock(&single).await?;
    observer.register_unix_time_clock(&multiple).await?;
    assert!(observer.process_session_time_repair().await?);
    assert!(observer.process_session_time_repair().await?);
    assert!(!observer.process_session_time_repair().await?);
    assert_eq!(timestamps(&observer, &single).await?, [None, None]);
    assert_eq!(timestamps(&observer, &multiple).await?, [None, None]);

    let clock = Arc::new(Clock);
    observer.modules = ModuleRegistry::new(vec![clock.clone()])?;
    observer.register_unix_time_clock(&single).await?;
    let single_id = single.federation_id.consensus_encode_to_vec();
    let from: i32 = observer
        .connection()
        .await?
        .query_one(
            "SELECT from_index FROM session_time_repairs
             WHERE federation_id = $1 AND block_height = -1",
            &[&single_id],
        )
        .await?
        .get(0);
    assert_eq!(from, 0, "first usable registration must repair old history");
    assert!(observer.process_session_time_repair().await?);
    let expected = [Some(i64::from(SELECTED_TIME)); 2];
    assert_eq!(timestamps(&observer, &single).await?, expected);

    observer.register_unix_time_clock(&multiple).await?;
    let multiple_id = multiple.federation_id.consensus_encode_to_vec();
    let state = observer
        .connection()
        .await?
        .query_one(
            "SELECT c.module_instance_id, c.accept_legacy, p.next_session
             FROM federation_unix_time_clocks c
             JOIN module_cursors p USING (federation_id)
             WHERE c.federation_id = $1 AND p.module_kind = $2",
            &[&multiple_id, &CLOCK_KIND.as_str()],
        )
        .await?;
    assert_eq!(state.get::<_, i32>(0), 5);
    assert!(!state.get::<_, bool>(1));
    assert_eq!(state.get::<_, i32>(2), 0, "ambiguous votes need replay");

    let caught_up = async {
        loop {
            let complete: bool = observer
                .connection()
                .await?
                .query_one(
                    "SELECT next_session = 2 AND repair_from IS NULL FROM module_cursors
                     WHERE federation_id = $1 AND module_kind = $2",
                    &[&multiple_id, &CLOCK_KIND.as_str()],
                )
                .await?
                .get(0);
            if complete {
                return anyhow::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            result = observer.project(clock, multiple.federation_id, multiple.config.clone()) => result,
            result = caught_up => result,
        }
    })
    .await??;
    assert!(observer.process_session_time_repair().await?);
    assert_eq!(timestamps(&observer, &multiple).await?, expected);
    pool.get()
        .await?
        .batch_execute(&format!(
            "RESET search_path; DROP SCHEMA {schema}, {wallet_schema}, {ln_schema} CASCADE"
        ))
        .await?;
    Ok(())
}
