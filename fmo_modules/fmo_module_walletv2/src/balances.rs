use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Decodable;
use fedimint_core::Amount;
use fmo_core::module::DbTransaction;

/// The wallet's value at the end of each day in `$1..=$2`. Every deposit and
/// withdrawal after the first deposit adds one history entry, whose `output`
/// is the value it left, so the entry for the day's last ledger item is the
/// balance; the first deposit's value is entry 0's `input`. Null when an item
/// has no session time or its entry is not stored yet.
pub(crate) const DAILY_BALANCES_SQL: &str = "WITH wallet AS (
        SELECT federation_id, min(module_instance_id) AS instance, min(history_end_index) AS history_end
        FROM fmo_walletv2.wallets GROUP BY federation_id HAVING count(*) = 1
    ), items AS (
        SELECT w.federation_id, st.estimated_session_timestamp::date AS day, count(*) AS n
        FROM wallet w
        CROSS JOIN LATERAL (
            SELECT t.session_index
            FROM transaction_inputs ti
            JOIN transactions t ON t.federation_id = ti.federation_id AND t.txid = ti.txid
            WHERE ti.federation_id = w.federation_id AND ti.kind = 'walletv2'
            UNION ALL
            SELECT t.session_index
            FROM transaction_outputs t_o
            JOIN transactions t ON t.federation_id = t_o.federation_id AND t.txid = t_o.txid
            WHERE t_o.federation_id = w.federation_id AND t_o.kind = 'walletv2'
        ) item
        LEFT JOIN session_times st
          ON st.federation_id = w.federation_id AND st.session_index = item.session_index
        GROUP BY 1, 2
    ), counted AS (
        SELECT w.federation_id, w.instance, w.history_end, days.day,
               (SELECT COALESCE(sum(i.n), 0)::bigint FROM items i
                WHERE i.federation_id = w.federation_id AND i.day <= days.day) AS settled,
               EXISTS (SELECT 1 FROM items i
                       WHERE i.federation_id = w.federation_id AND i.day IS NULL) AS undated
        FROM wallet w
        CROSS JOIN (SELECT $1::date + n AS day
                    FROM generate_series(0, $2::date - $1::date) AS n) days
    )
    SELECT c.federation_id, c.day,
           CASE WHEN c.undated THEN NULL
                WHEN c.settled = 0 THEN 0
                ELSE (SELECT CASE WHEN c.settled = 1 THEN (h.data ->> 'input_msat')::bigint
                                  ELSE (h.data ->> 'output_msat')::bigint END
                      FROM fmo_walletv2.chain h
                      WHERE h.federation_id = c.federation_id AND h.module_instance_id = c.instance
                        AND h.tx_index = GREATEST(c.settled - 2, 0) AND h.tx_index <= c.history_end)
           END
    FROM counted c";

pub(crate) async fn daily(
    dbtx: &DbTransaction<'_>,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<HashMap<FederationId, BTreeMap<NaiveDate, Amount>>> {
    let mut balances: HashMap<FederationId, BTreeMap<NaiveDate, Amount>> = HashMap::new();
    for row in dbtx.query(DAILY_BALANCES_SQL, &[&from, &to]).await? {
        let Some(msats) = row
            .get::<_, Option<i64>>(2)
            .and_then(|msats| u64::try_from(msats).ok())
        else {
            continue;
        };
        let federation_id =
            FederationId::consensus_decode_whole(&row.get::<_, Vec<u8>>(0), &Default::default())?;
        balances
            .entry(federation_id)
            .or_default()
            .insert(row.get(1), Amount::from_msats(msats));
    }
    Ok(balances)
}
