use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use anyhow::{bail, ensure, Context};
use bitcoin::hashes::{sha256, HashEngine};
use bitcoin::Txid;
use deadpool_postgres::GenericClient;
use fedimint_core::config::{FederationId, GlobalClientConfig};
use fedimint_core::encoding::Encodable;
use fedimint_core::invite_code::InviteCode;
use fedimint_core::secp256k1::schnorr::Signature;
use fedimint_core::secp256k1::{Message, XOnlyPublicKey, SECP256K1};
use fedimint_core::util::SafeUrl;
use fedimint_core::{BitcoinHash, NumPeers, PeerId};
use fmo_api_types::{ClosureDonation, ClosureStatement};
use nostr_sdk::{Event, EventId, Kind};
use serde::Deserialize;
use tracing::{debug, info, warn};

use crate::federation::db::Federation;
use crate::federation::observer::FederationObserver;
use crate::util::query_opt;

pub(crate) const CLOSURE_STATEMENT_EVENT_KIND: Kind = Kind::Custom(38174);

const SIGNATURE_DOMAIN: &[u8] = b"fedimint-closure-statement";
const STATEMENT_VERSION: u64 = 1;
const MAX_CONTENT_BYTES: usize = 16 * 1024;
const MAX_GUARDIAN_TAGS: usize = 256;
const MAX_STATEMENTS_PER_GUARDIAN: i64 = 16;
const MAX_EVENTS_CHECKED_PER_SYNC: usize = 512;
const MAX_IGNORED_EVENTS: usize = 65_536;
const END_OF_YEAR_9999: u64 = 253_402_300_799;

const INSERT_SIGNATURES_SQL: &str = "
    INSERT INTO nostr_closure_signatures
        (federation_id, content_hash, peer_id, content, issued_at, signature, event_id, fetch_time)
    SELECT $1, $2, signed.peer_id, $3, $4, signed.signature, $5, $6
    FROM UNNEST($7::integer[], $8::bytea[]) AS signed (peer_id, signature)
    ON CONFLICT DO NOTHING
    RETURNING peer_id
";

const PRUNE_SIGNATURES_SQL: &str = "
    WITH backed AS (
        SELECT content_hash, peer_id, issued_at,
               COUNT(*) OVER (PARTITION BY content_hash) AS signers
        FROM nostr_closure_signatures
        WHERE federation_id = $1
    ), shown AS (
        SELECT content_hash
        FROM backed
        WHERE signers >= $3
        ORDER BY issued_at DESC, signers DESC, content_hash
        LIMIT 1
    ), ranked AS (
        SELECT backed.content_hash, backed.peer_id,
               row_number() OVER (
                   PARTITION BY backed.peer_id
                   ORDER BY shown.content_hash IS NOT NULL DESC, backed.issued_at DESC,
                            backed.signers DESC, backed.content_hash
               ) AS rank
        FROM backed
        LEFT JOIN shown ON shown.content_hash = backed.content_hash
    )
    DELETE FROM nostr_closure_signatures stored
    USING ranked
    WHERE stored.federation_id = $1
      AND stored.content_hash = ranked.content_hash
      AND stored.peer_id = ranked.peer_id
      AND ranked.rank > $2
    RETURNING stored.content_hash, stored.peer_id
";

const SHOWN_STATEMENT_SQL: &str = "
    SELECT content, signers
    FROM (
        SELECT content_hash, content, issued_at,
               array_agg(peer_id ORDER BY peer_id) AS signers
        FROM nostr_closure_signatures
        WHERE federation_id = $1 AND peer_id = ANY($2)
        GROUP BY content_hash, content, issued_at
    ) statements
    ORDER BY (cardinality(signers) >= $3) DESC, issued_at DESC, cardinality(signers) DESC,
             content_hash
    LIMIT 1
";

#[derive(Debug, Deserialize)]
struct Statement {
    version: u64,
    closed_at: u64,
    issued_at: u64,
    successor: Option<InviteCode>,
    #[serde(default)]
    donations: Vec<Donation>,
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Donation {
    recipient: String,
    recipient_url: Option<SafeUrl>,
    amount_sat: u64,
    txid: Txid,
    receipt_url: Option<SafeUrl>,
}

fn parse_statement(content: &str) -> anyhow::Result<Statement> {
    let statement: Statement =
        serde_json::from_str(content).context("Invalid closure statement")?;
    ensure!(
        statement.version == STATEMENT_VERSION,
        "Unsupported statement version {}",
        statement.version
    );
    ensure!(
        statement.closed_at <= END_OF_YEAR_9999 && statement.issued_at <= END_OF_YEAR_9999,
        "Statement dates are out of range"
    );
    Ok(statement)
}

#[derive(Debug, Clone)]
pub(crate) struct GuardianKeys {
    federation_id: FederationId,
    keys: BTreeMap<PeerId, XOnlyPublicKey>,
}

impl GuardianKeys {
    /// Fails unless the config has one distinct broadcast key per guardian
    pub(crate) fn from_config(global: &GlobalClientConfig) -> anyhow::Result<Self> {
        let broadcast_public_keys = global
            .broadcast_public_keys
            .as_ref()
            .context("Federation config has no broadcast public keys")?;
        ensure!(
            !broadcast_public_keys.is_empty(),
            "Federation config has no guardians"
        );
        ensure!(
            broadcast_public_keys.keys().eq(global.api_endpoints.keys()),
            "Federation config has broadcast public keys for other peers than its API endpoints"
        );
        let keys = broadcast_public_keys
            .iter()
            .map(|(peer_id, key)| (*peer_id, key.x_only_public_key().0))
            .collect::<BTreeMap<_, _>>();
        let distinct = keys
            .values()
            .map(XOnlyPublicKey::serialize)
            .collect::<HashSet<_>>();
        ensure!(
            distinct.len() == keys.len(),
            "Federation config uses one broadcast public key for several guardians"
        );

        Ok(Self {
            federation_id: global.calculate_federation_id(),
            keys,
        })
    }

    fn total(&self) -> usize {
        self.keys.len()
    }

    fn threshold(&self) -> usize {
        NumPeers::from(self.keys.len()).threshold()
    }
}

#[derive(Debug)]
pub(crate) struct VerifiedClosure {
    federation_id: FederationId,
    event_id: [u8; 32],
    content: String,
    issued_at: u64,
    signatures: BTreeMap<PeerId, Signature>,
}

/// The federation a closure event names: it must carry exactly one `d` tag
pub(crate) fn tagged_closure_federation(event: &Event) -> anyhow::Result<FederationId> {
    let mut d_tags = event
        .tags()
        .iter()
        .filter(|tag| tag.as_vec().first().is_some_and(|name| name == "d"));
    let (Some(d_tag), None) = (d_tags.next(), d_tags.next()) else {
        bail!("Event must have exactly one d tag");
    };
    d_tag
        .as_vec()
        .get(1)
        .context("d tag has no value")?
        .parse()
        .context("d tag is not a federation id")
}

fn signing_message(federation_id: FederationId, content: &str) -> Message {
    let mut engine = sha256::Hash::engine();
    engine.input(SIGNATURE_DOMAIN);
    engine.input(&federation_id.0.to_byte_array());
    engine.input(content.as_bytes());
    Message::from_digest(sha256::Hash::from_engine(engine).to_byte_array())
}

fn guardian_signature(tag: &[String]) -> Option<(PeerId, Signature)> {
    let [name, peer_id, signature, ..] = tag else {
        return None;
    };
    if name != "guardian" {
        return None;
    }
    Some((peer_id.parse().ok()?, signature.parse().ok()?))
}

fn tagged_signatures(event: &Event) -> impl Iterator<Item = (PeerId, Signature)> + '_ {
    event
        .tags()
        .iter()
        .filter_map(|tag| guardian_signature(tag.as_vec()))
        .take(MAX_GUARDIAN_TAGS)
}

fn content_hash(content: &str) -> [u8; 32] {
    sha256::Hash::hash(content.as_bytes()).to_byte_array()
}

/// A closure event's valid guardian signatures, or why the event is refused
pub(crate) fn verify_closure_event(
    event: &Event,
    keys: &GuardianKeys,
) -> anyhow::Result<VerifiedClosure> {
    ensure!(
        event.kind == CLOSURE_STATEMENT_EVENT_KIND,
        "Not a closure statement event"
    );
    ensure!(
        event.content.len() <= MAX_CONTENT_BYTES,
        "Statement is larger than {MAX_CONTENT_BYTES} bytes"
    );
    let federation_id = tagged_closure_federation(event)?;
    ensure!(
        federation_id == keys.federation_id,
        "Event is for federation {federation_id}, the keys are for {}",
        keys.federation_id
    );
    let statement = parse_statement(&event.content)?;
    event.verify().context("Invalid Nostr event signature")?;

    let message = signing_message(federation_id, &event.content);
    let mut signatures = BTreeMap::new();
    let mut checked = HashSet::new();
    for (peer_id, signature) in tagged_signatures(event) {
        let Some(key) = keys.keys.get(&peer_id) else {
            continue;
        };
        if checked.insert(peer_id) && SECP256K1.verify_schnorr(&signature, &message, key).is_ok() {
            signatures.insert(peer_id, signature);
        }
    }
    ensure!(!signatures.is_empty(), "No valid guardian signature");

    Ok(VerifiedClosure {
        federation_id,
        event_id: event.id.to_bytes(),
        content: event.content.clone(),
        issued_at: statement.issued_at,
        signatures,
    })
}

/// Adds a verified event's signatures, trims each guardian's quota and counts
/// new ones kept
async fn store_signatures(
    client: &impl GenericClient,
    verified: &VerifiedClosure,
    threshold: usize,
) -> anyhow::Result<u64> {
    let federation_id = verified.federation_id.consensus_encode_to_vec();
    let content_hash = content_hash(&verified.content).to_vec();
    let peer_ids = verified
        .signatures
        .keys()
        .map(|peer_id| i32::from(u16::from(*peer_id)))
        .collect::<Vec<_>>();
    let signatures = verified
        .signatures
        .values()
        .map(|signature| signature.serialize().to_vec())
        .collect::<Vec<_>>();

    let inserted = client
        .query(
            INSERT_SIGNATURES_SQL,
            &[
                &federation_id,
                &content_hash,
                &verified.content,
                &(verified.issued_at as i64),
                &verified.event_id.to_vec(),
                &chrono::Utc::now().naive_utc(),
                &peer_ids,
                &signatures,
            ],
        )
        .await?
        .iter()
        .map(|row| row.get::<_, i32>(0))
        .collect::<HashSet<_>>();
    if inserted.is_empty() {
        return Ok(0);
    }
    let pruned = client
        .query(
            PRUNE_SIGNATURES_SQL,
            &[
                &federation_id,
                &MAX_STATEMENTS_PER_GUARDIAN,
                &(threshold as i64),
            ],
        )
        .await?
        .iter()
        .filter(|row| row.get::<_, Vec<u8>>(0) == content_hash)
        .map(|row| row.get::<_, i32>(1))
        .collect::<HashSet<_>>();
    Ok(inserted.difference(&pruned).count() as u64)
}

/// Newest statement signed by a threshold of guardians, else by any guardian
async fn shown_statement(
    client: &impl GenericClient,
    keys: &GuardianKeys,
) -> anyhow::Result<Option<ClosureStatement>> {
    let peer_ids = keys
        .keys
        .keys()
        .map(|peer_id| i32::from(u16::from(*peer_id)))
        .collect::<Vec<_>>();
    let Some(row) = client
        .query_opt(
            SHOWN_STATEMENT_SQL,
            &[
                &keys.federation_id.consensus_encode_to_vec(),
                &peer_ids,
                &(keys.threshold() as i32),
            ],
        )
        .await?
    else {
        return Ok(None);
    };
    let statement = match parse_statement(row.get(0)) {
        Ok(statement) => statement,
        Err(error) => {
            warn!(federation_id = %keys.federation_id, %error, "Stored closure statement is unreadable");
            return Ok(None);
        }
    };
    let signers = row
        .get::<_, Vec<i32>>(1)
        .into_iter()
        .map(|peer_id| PeerId::from(peer_id as u16))
        .collect();
    Ok(Some(api_statement(statement, signers, keys)))
}

/// What the API shows; a statement below the threshold keeps no successor,
/// donations or message
fn api_statement(
    statement: Statement,
    signers: Vec<PeerId>,
    keys: &GuardianKeys,
) -> ClosureStatement {
    let confirmed = signers.len() >= keys.threshold();
    let successor = statement
        .successor
        .filter(|invite| confirmed && invite.federation_id() != keys.federation_id);
    ClosureStatement {
        closed_at: statement.closed_at,
        issued_at: statement.issued_at,
        successor_id: successor.as_ref().map(InviteCode::federation_id),
        successor: successor
            .filter(|invite| invite.api_secret().is_none())
            .map(|invite| invite.to_string()),
        successor_name: None,
        donations: statement
            .donations
            .into_iter()
            .filter(|_| confirmed)
            .map(|donation| ClosureDonation {
                recipient: donation.recipient,
                recipient_url: donation.recipient_url.and_then(https_link),
                amount_sat: donation.amount_sat,
                txid: donation.txid,
                receipt_url: donation.receipt_url.and_then(https_link),
            })
            .collect(),
        message: statement.message.filter(|_| confirmed),
        signers,
        threshold: keys.threshold() as u32,
        total: keys.total() as u32,
    }
}

/// An `https` link without credentials, the only kind passed on to the frontend
fn https_link(url: SafeUrl) -> Option<String> {
    let url = url.to_unsafe();
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.to_string())
}

struct ObservedFederation {
    keys: GuardianKeys,
    stored: HashMap<Vec<u8>, HashSet<PeerId>>,
    checked: usize,
}

/// An observed federation's keys and its stored signers per statement hash
async fn observed_federation(
    client: &impl GenericClient,
    federation_id: FederationId,
) -> anyhow::Result<Option<ObservedFederation>> {
    let id = federation_id.consensus_encode_to_vec();
    let observed: Option<Federation> = query_opt(
        client,
        "SELECT * FROM federations WHERE federation_id = $1",
        &[&id],
    )
    .await?;
    let Some(federation) = observed else {
        return Ok(None);
    };
    let keys = match GuardianKeys::from_config(&federation.config.global) {
        Ok(keys) => keys,
        Err(error) => {
            debug!(%federation_id, %error, "Closure statements can't be verified");
            return Ok(None);
        }
    };
    let mut stored: HashMap<Vec<u8>, HashSet<PeerId>> = HashMap::new();
    let rows = client
        .query(
            "SELECT content_hash, peer_id FROM nostr_closure_signatures WHERE federation_id = $1",
            &[&id],
        )
        .await?;
    for row in rows {
        stored
            .entry(row.get(0))
            .or_default()
            .insert(PeerId::from(row.get::<_, i32>(1) as u16));
    }
    Ok(Some(ObservedFederation {
        keys,
        stored,
        checked: 0,
    }))
}

/// Whether an event tags a guardian not yet stored as a signer of its statement
fn tags_new_signer(event: &Event, federation: &ObservedFederation) -> bool {
    let stored = federation
        .stored
        .get(content_hash(&event.content).as_slice());
    tagged_signatures(event).any(|(peer_id, _)| {
        federation.keys.keys.contains_key(&peer_id)
            && !stored.is_some_and(|signers| signers.contains(&peer_id))
    })
}

/// Closure events that added no signature, so later syncs skip them
#[derive(Debug, Default)]
pub(crate) struct IgnoredEvents {
    ids: HashSet<EventId>,
    order: VecDeque<EventId>,
}

impl IgnoredEvents {
    fn contains(&self, id: &EventId) -> bool {
        self.ids.contains(id)
    }

    fn insert(&mut self, id: EventId) {
        if self.ids.insert(id) {
            self.order.push_back(id);
        }
        if self.order.len() > MAX_IGNORED_EVENTS {
            if let Some(oldest) = self.order.pop_front() {
                self.ids.remove(&oldest);
            }
        }
    }
}

/// Stores valid guardian signatures of closure events for observed federations
async fn store_events(
    client: &mut impl GenericClient,
    events: &[Event],
    ignored: &mut IgnoredEvents,
) -> anyhow::Result<u64> {
    let mut federations: HashMap<FederationId, Option<ObservedFederation>> = HashMap::new();
    let mut stored = 0;
    for event in events {
        if ignored.contains(&event.id) {
            continue;
        }
        let federation_id = match tagged_closure_federation(event) {
            Ok(federation_id) => federation_id,
            Err(error) => {
                debug!(event_id = %event.id, %error, "Skipping closure event");
                continue;
            }
        };
        let federation = match federations.entry(federation_id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unknown) => {
                unknown.insert(observed_federation(client, federation_id).await?)
            }
        };
        let Some(federation) = federation else {
            continue;
        };
        if !tags_new_signer(event, federation) {
            continue;
        }
        federation.checked += 1;
        if federation.checked > MAX_EVENTS_CHECKED_PER_SYNC {
            if federation.checked == MAX_EVENTS_CHECKED_PER_SYNC + 1 {
                warn!(
                    %federation_id,
                    limit = MAX_EVENTS_CHECKED_PER_SYNC,
                    "Too many new closure events; checking the rest on the next sync"
                );
            }
            continue;
        }
        let verified = match verify_closure_event(event, &federation.keys) {
            Ok(verified) => verified,
            Err(error) => {
                debug!(%federation_id, event_id = %event.id, %error, "Skipping closure event");
                ignored.insert(event.id);
                continue;
            }
        };
        let transaction = client.transaction().await?;
        let kept = store_signatures(&transaction, &verified, federation.keys.threshold()).await?;
        transaction.commit().await?;
        federation
            .stored
            .entry(content_hash(&verified.content).to_vec())
            .or_default()
            .extend(verified.signatures.keys().copied());
        if kept == 0 {
            ignored.insert(event.id);
            continue;
        }
        info!(
            %federation_id,
            event_id = %event.id,
            signers = ?verified.signatures.keys().collect::<Vec<_>>(),
            "Stored closure statement signatures"
        );
        stored += kept;
    }
    Ok(stored)
}

/// Closure statement to show for a federation, if a guardian signed one
pub(crate) async fn closure_statement(
    client: &impl GenericClient,
    federation: &Federation,
) -> anyhow::Result<Option<ClosureStatement>> {
    let Ok(keys) = GuardianKeys::from_config(&federation.config.global) else {
        return Ok(None);
    };
    shown_statement(client, &keys).await
}

impl FederationObserver {
    pub(crate) async fn store_closure_events(&self, events: &[Event]) -> anyhow::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut ignored = self.closure_events_ignored.lock().await;
        let stored = store_events(&mut self.connection().await?, events, &mut ignored).await?;
        debug!(
            fetched = events.len(),
            stored, "Synced closure statement signatures"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
