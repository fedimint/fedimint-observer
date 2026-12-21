use std::collections::BTreeMap;

use deadpool_postgres::GenericClient;
use fedimint_core::config::{ClientConfig, FederationId, GlobalClientConfig};
use fedimint_core::encoding::Encodable;
use fedimint_core::invite_code::InviteCode;
use fedimint_core::secp256k1::{Keypair, SecretKey, SECP256K1};
use fedimint_core::util::SafeUrl;
use fedimint_core::PeerId;
use nostr_sdk::{Event, EventBuilder, Keys, Tag};
use serde_json::json;

use super::{
    api_statement, parse_statement, shown_statement, signing_message, store_events,
    verify_closure_event, GuardianKeys, IgnoredEvents, CLOSURE_STATEMENT_EVENT_KIND,
    MAX_CONTENT_BYTES, MAX_IGNORED_EVENTS, MAX_STATEMENTS_PER_GUARDIAN,
};

const TOOL_FIXTURE: &str = include_str!("fixtures/fedimint_pr9740_tool.json");
const TXID: &str = "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";

struct TestFederation {
    config: GlobalClientConfig,
    keys: GuardianKeys,
    keypairs: Vec<Keypair>,
}

fn config_json(seed: u8, keypairs: &[Keypair]) -> serde_json::Value {
    let peers = || (0..keypairs.len()).map(|peer| peer.to_string());
    json!({
        "api_endpoints": peers()
            .map(|peer| {
                let endpoint = json!({
                    "name": format!("peer-{peer}"),
                    "url": format!("wss://guardian-{seed}-{peer}.example.org/"),
                });
                (peer, endpoint)
            })
            .collect::<serde_json::Map<_, _>>(),
        "broadcast_public_keys": peers()
            .zip(keypairs)
            .map(|(peer, keypair)| (peer, json!(keypair.public_key())))
            .collect::<serde_json::Map<_, _>>(),
        "consensus_version": {"major": 2, "minor": 1},
        "meta": {},
    })
}

fn federation(seed: u8, guardians: u8) -> TestFederation {
    let keypairs = (1..=guardians)
        .map(|peer| {
            let secret = SecretKey::from_slice(&[seed, peer].repeat(16)).unwrap();
            Keypair::from_secret_key(SECP256K1, &secret)
        })
        .collect::<Vec<_>>();
    let config: GlobalClientConfig = serde_json::from_value(config_json(seed, &keypairs)).unwrap();
    let keys = GuardianKeys::from_config(&config).unwrap();
    TestFederation {
        config,
        keys,
        keypairs,
    }
}

fn statement(issued_at: u64, message: &str) -> String {
    json!({
        "version": 1,
        "closed_at": 1_767_225_600_u64,
        "issued_at": issued_at,
        "message": message,
    })
    .to_string()
}

fn guardian_tag(federation: &TestFederation, peer: u16, content: &str) -> Vec<String> {
    let signature = SECP256K1.sign_schnorr_no_aux_rand(
        &signing_message(federation.keys.federation_id, content),
        &federation.keypairs[usize::from(peer)],
    );
    vec![
        "guardian".to_owned(),
        peer.to_string(),
        signature.to_string(),
    ]
}

fn closure_event(
    federation_id: FederationId,
    content: &str,
    guardian_tags: &[Vec<String>],
) -> Event {
    let tags = std::iter::once(Tag::identifier(federation_id.to_string()))
        .chain(guardian_tags.iter().map(|tag| Tag::parse(tag).unwrap()));
    EventBuilder::new(CLOSURE_STATEMENT_EVENT_KIND, content, tags)
        .to_event(&Keys::generate())
        .unwrap()
}

fn signed_event(federation: &TestFederation, content: &str, peers: &[u16]) -> Event {
    let tags = peers
        .iter()
        .map(|peer| guardian_tag(federation, *peer, content))
        .collect::<Vec<_>>();
    closure_event(federation.keys.federation_id, content, &tags)
}

fn signers(event: &Event, keys: &GuardianKeys) -> Vec<u16> {
    verify_closure_event(event, keys)
        .unwrap()
        .signatures
        .keys()
        .map(|peer_id| u16::from(*peer_id))
        .collect()
}

fn edited(event: &Event, field: &str, value: serde_json::Value) -> Event {
    let mut json = serde_json::to_value(event).unwrap();
    json[field] = value;
    serde_json::from_value(json).unwrap()
}

#[test]
fn statement_signed_by_the_fedimint_tool_verifies() {
    let fixture: serde_json::Value = serde_json::from_str(TOOL_FIXTURE).unwrap();
    let config: GlobalClientConfig =
        serde_json::from_value(fixture["client_config"].clone()).unwrap();
    let keys = GuardianKeys::from_config(&config).unwrap();
    let published = |unsigned: &serde_json::Value| {
        assert_eq!(unsigned["kind"], 38174);
        let tags = unsigned["tags"].as_array().unwrap().iter().map(|tag| {
            Tag::parse(&serde_json::from_value::<Vec<String>>(tag.clone()).unwrap()).unwrap()
        });
        EventBuilder::new(
            CLOSURE_STATEMENT_EVENT_KIND,
            unsigned["content"].as_str().unwrap(),
            tags,
        )
        .to_event(&Keys::generate())
        .unwrap()
    };

    assert_eq!(keys.federation_id.to_string(), fixture["federation_id"]);
    assert_eq!((keys.threshold(), keys.total()), (3, 4));
    assert_eq!(signers(&published(&fixture["event"]), &keys), [0, 2, 3]);
    assert_eq!(
        signers(&published(&fixture["single_signer_event"]), &keys),
        [1]
    );

    let verified = verify_closure_event(&published(&fixture["event"]), &keys).unwrap();
    let shown = api_statement(
        parse_statement(&verified.content).unwrap(),
        verified.signatures.keys().copied().collect(),
        &keys,
    );
    assert_eq!(
        (shown.closed_at, shown.issued_at),
        (1_767_225_600, 1_767_312_000)
    );
    assert_eq!(shown.donations[0].amount_sat, 1_250_000);
    assert_eq!(shown.donations[0].txid.to_string(), TXID);
    assert_eq!(
        shown.donations[0].receipt_url.as_deref(),
        Some("https://example.org/receipt")
    );
}

#[test]
fn invalid_duplicate_and_unknown_guardian_tags_are_dropped() {
    let federation = federation(1, 4);
    let content = statement(100, "closed");
    let valid = |peer| guardian_tag(&federation, peer, &content);
    let claimed_by = |peer: u16| {
        let mut tag = valid(1);
        tag[1] = peer.to_string();
        tag
    };
    let event = closure_event(
        federation.keys.federation_id,
        &content,
        &[
            valid(0),
            valid(0),
            claimed_by(2),
            claimed_by(7),
            vec!["guardian".to_owned(), "1".to_owned(), "not-hex".to_owned()],
            vec!["guardian".to_owned(), "3".to_owned()],
            valid(1),
        ],
    );

    assert_eq!(signers(&event, &federation.keys), [0, 1]);

    let mut bogus = valid(1);
    bogus[1] = "0".to_owned();
    let repeated = closure_event(
        federation.keys.federation_id,
        &content,
        &[bogus.clone(), bogus, valid(0), valid(1)],
    );
    assert_eq!(
        signers(&repeated, &federation.keys),
        [1],
        "each guardian's signature is checked once per event"
    );
}

#[test]
fn ignored_events_are_bounded() {
    let mut ignored = IgnoredEvents::default();
    let federation = federation(1, 1);
    let content = statement(1, "x");
    let first = signed_event(&federation, &content, &[0]).id;
    ignored.insert(first);
    ignored.insert(first);
    assert_eq!(ignored.order.len(), 1);
    for index in 0..MAX_IGNORED_EVENTS {
        let bytes = [index.to_le_bytes(), [0; 8], [0; 8], [1; 8]].concat();
        ignored.insert(nostr_sdk::EventId::from_slice(&bytes).unwrap());
    }
    assert_eq!(ignored.ids.len(), MAX_IGNORED_EVENTS);
    assert!(
        !ignored.contains(&first),
        "the oldest event is forgotten first"
    );
}

#[test]
fn signature_covers_the_exact_bytes_and_the_federation() {
    let federation = federation(1, 4);
    let other = TestFederation {
        keys: GuardianKeys {
            federation_id: FederationId::dummy(),
            ..federation.keys.clone()
        },
        config: federation.config.clone(),
        keypairs: federation.keypairs.clone(),
    };
    let content = statement(100, "closed");
    let tags = [guardian_tag(&federation, 0, &content)];

    let same_bytes = closure_event(federation.keys.federation_id, &content, &tags);
    assert_eq!(signers(&same_bytes, &federation.keys), [0]);

    let other_bytes = closure_event(
        federation.keys.federation_id,
        &format!("{content}\n"),
        &tags,
    );
    assert!(verify_closure_event(&other_bytes, &federation.keys).is_err());

    let other_federation = closure_event(other.keys.federation_id, &content, &tags);
    assert!(verify_closure_event(&other_federation, &other.keys).is_err());
    assert!(verify_closure_event(&other_federation, &federation.keys).is_err());
}

#[test]
fn malformed_events_are_refused() {
    let federation = federation(1, 4);
    let federation_id = federation.keys.federation_id;
    let content = statement(100, "closed");
    let event = signed_event(&federation, &content, &[0, 1, 2]);
    let refusal = |event: &Event| {
        format!(
            "{:#}",
            verify_closure_event(event, &federation.keys).unwrap_err()
        )
    };
    let signed = |content: &str| signed_event(&federation, content, &[0, 1, 2]);
    let second_d_tag = vec!["d".to_owned(), federation_id.to_string()];
    let signature = guardian_tag(&federation, 0, &content);
    let cases = [
        (
            edited(&event, "kind", json!(38173)),
            "Not a closure statement",
        ),
        (
            edited(&event, "created_at", json!(1)),
            "Invalid Nostr event",
        ),
        (
            edited(&event, "content", json!(statement(101, "edited"))),
            "Invalid Nostr event",
        ),
        (
            closure_event(federation_id, &content, &[second_d_tag, signature]),
            "exactly one d tag",
        ),
        (
            closure_event(federation_id, &content, &[]),
            "No valid guardian signature",
        ),
        (
            signed(&json!({"version": 2, "closed_at": 1, "issued_at": 2}).to_string()),
            "Unsupported statement version",
        ),
        (
            signed(&json!({"version": 1, "issued_at": 2}).to_string()),
            "Invalid closure statement",
        ),
        (
            signed(
                &json!({"version": 1, "closed_at": 1, "issued_at": 253_402_300_800_u64})
                    .to_string(),
            ),
            "out of range",
        ),
        (
            signed(
                &json!({"version": 1, "closed_at": 1, "issued_at": 2, "successor": "fed1nope"})
                    .to_string(),
            ),
            "Invalid closure statement",
        ),
        (
            signed(
                &json!({"version": 1, "closed_at": 1, "issued_at": 2,
                        "donations": [{"recipient": "x", "amount_sat": 1, "txid": "abc"}]})
                .to_string(),
            ),
            "Invalid closure statement",
        ),
        (
            signed(&statement(100, &"x".repeat(MAX_CONTENT_BYTES))),
            "larger than",
        ),
        (signed("[]"), "Invalid closure statement"),
    ];

    assert_eq!(signers(&event, &federation.keys), [0, 1, 2]);
    for (event, reason) in cases {
        let refusal = refusal(&event);
        assert!(refusal.contains(reason), "{refusal}");
    }
}

#[test]
fn config_must_have_one_distinct_key_per_guardian() {
    let federation = federation(1, 4);
    let keys_of = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut config = config_json(1, &federation.keypairs);
        edit(&mut config);
        GuardianKeys::from_config(&serde_json::from_value::<GlobalClientConfig>(config).unwrap())
    };

    assert!(keys_of(&|_| {}).is_ok());
    assert!(keys_of(&|config| {
        config["broadcast_public_keys"]
            .as_object_mut()
            .unwrap()
            .retain(|peer, _| peer == "0");
    })
    .is_err());
    assert!(keys_of(&|config| {
        config["broadcast_public_keys"]["1"] = config["broadcast_public_keys"]["0"].clone();
    })
    .is_err());
    assert!(keys_of(&|config| {
        config
            .as_object_mut()
            .unwrap()
            .remove("broadcast_public_keys");
    })
    .is_err());
}

#[test]
fn secrets_and_unsafe_links_are_withheld() {
    let successor = federation(2, 4);
    let federation = federation(1, 4);
    let invite = |federation: &TestFederation, api_secret: Option<&str>| {
        InviteCode::new(
            SafeUrl::parse("wss://guardian.example.org/").unwrap(),
            PeerId::from(0),
            federation.keys.federation_id,
            api_secret.map(str::to_owned),
        )
        .to_string()
    };
    let shown = |successor: String| {
        let content = json!({
            "version": 1,
            "closed_at": 10,
            "issued_at": 20,
            "successor": successor,
            "donations": [
                {"recipient": "A", "recipient_url": "https://example.org/", "amount_sat": 1,
                 "txid": TXID, "receipt_url": "http://example.org/receipt"},
                {"recipient": "B", "recipient_url": "https://user:pass@example.org/",
                 "amount_sat": 2, "txid": TXID, "receipt_url": "javascript:alert(1)"},
            ],
        })
        .to_string();
        api_statement(
            parse_statement(&content).unwrap(),
            vec![PeerId::from(0), PeerId::from(1), PeerId::from(2)],
            &federation.keys,
        )
    };

    let content = json!({
        "version": 1, "closed_at": 10, "issued_at": 20, "message": "Join us",
        "successor": invite(&successor, None),
        "donations": [{"recipient": "A", "amount_sat": 1, "txid": TXID}],
    })
    .to_string();
    let unconfirmed = api_statement(
        parse_statement(&content).unwrap(),
        vec![PeerId::from(0), PeerId::from(1)],
        &federation.keys,
    );
    assert_eq!(
        (unconfirmed.successor, unconfirmed.successor_id),
        (None, None),
        "below the threshold no guardian can point members elsewhere"
    );
    assert!(unconfirmed.donations.is_empty());
    assert_eq!(unconfirmed.message, None);
    assert_eq!(unconfirmed.signers.len(), 2);

    let open = shown(invite(&successor, None));
    assert_eq!(open.successor, Some(invite(&successor, None)));
    assert_eq!(open.successor_id, Some(successor.keys.federation_id));
    assert_eq!(
        open.donations[0].recipient_url.as_deref(),
        Some("https://example.org/")
    );
    assert_eq!(open.donations[0].receipt_url, None);
    assert_eq!(open.donations[1].recipient_url, None);
    assert_eq!(open.donations[1].receipt_url, None);
    assert_eq!((open.threshold, open.total), (3, 4));

    let secret = shown(invite(&successor, Some("secret")));
    assert_eq!(secret.successor, None);
    assert_eq!(secret.successor_id, Some(successor.keys.federation_id));

    let itself = shown(invite(&federation, None));
    assert_eq!((itself.successor, itself.successor_id), (None, None));
}

async fn store(
    client: &mut impl GenericClient,
    federation: &TestFederation,
    content: &str,
    peers: &[u16],
) -> anyhow::Result<u64> {
    store_events(
        client,
        &[signed_event(federation, content, peers)],
        &mut IgnoredEvents::default(),
    )
    .await
}

async fn shown(
    client: &impl GenericClient,
    federation: &TestFederation,
) -> anyhow::Result<(u64, Vec<u16>)> {
    let statement = shown_statement(client, &federation.keys)
        .await?
        .expect("a statement is stored");
    let signers = statement
        .signers
        .iter()
        .map(|peer_id| u16::from(*peer_id))
        .collect();
    Ok((statement.issued_at, signers))
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_closure_signatures_are_bounded_and_ranked() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let mut tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE SCHEMA fmo_closure_test; SET LOCAL search_path TO fmo_closure_test;
         CREATE TABLE federations (federation_id BYTEA PRIMARY KEY, config BYTEA NOT NULL);
         CREATE TABLE schema_version (version INTEGER);",
    )
    .await?;
    tx.batch_execute(include_str!("../../../schema/v16.sql"))
        .await?;

    let unobserved = federation(3, 4);
    let busy = federation(4, 4);
    let lone = federation(2, 4);
    let federation = federation(1, 4);
    let federation_id = federation.keys.federation_id.consensus_encode_to_vec();
    for observed in [&federation, &lone, &busy] {
        let config = ClientConfig {
            global: observed.config.clone(),
            modules: BTreeMap::new(),
        };
        tx.execute(
            "INSERT INTO federations VALUES ($1, $2)",
            &[
                &observed.keys.federation_id.consensus_encode_to_vec(),
                &config.consensus_encode_to_vec(),
            ],
        )
        .await?;
    }
    assert_eq!(shown_statement(&tx, &federation.keys).await?, None);
    let first = statement(100, "first");
    let correction = statement(200, "correction");

    let unsigned = closure_event(federation.keys.federation_id, &first, &[]);
    let elsewhere = signed_event(&unobserved, &first, &[0, 1, 2]);
    let mut forged_tag = guardian_tag(&federation, 1, &first);
    forged_tag[1] = "0".to_owned();
    let forged = closure_event(federation.keys.federation_id, &first, &[forged_tag]);
    let mut ignored = IgnoredEvents::default();
    assert_eq!(
        store_events(
            &mut tx,
            &[unsigned.clone(), elsewhere, forged.clone()],
            &mut ignored
        )
        .await?,
        0
    );
    assert!(
        ignored.contains(&forged.id),
        "a refused event is not checked again"
    );
    assert!(!ignored.contains(&unsigned.id));
    assert_eq!(shown_statement(&tx, &federation.keys).await?, None);

    assert_eq!(store(&mut tx, &federation, &first, &[0, 1, 2]).await?, 3);
    assert_eq!(store(&mut tx, &federation, &first, &[0, 1, 2]).await?, 0);
    let repeated = signed_event(&federation, &first, &[0, 1]);
    let batch = [repeated.clone(), repeated];
    assert_eq!(
        store_events(&mut tx, &batch, &mut IgnoredEvents::default()).await?,
        0
    );
    assert_eq!(shown(&tx, &federation).await?, (100, vec![0, 1, 2]));

    assert_eq!(store(&mut tx, &federation, &first, &[0, 1, 2, 3]).await?, 1);
    store(&mut tx, &federation, &correction, &[3]).await?;
    assert_eq!(shown(&tx, &federation).await?, (100, vec![0, 1, 2, 3]));

    store(&mut tx, &federation, &correction, &[0]).await?;
    store(&mut tx, &federation, &correction, &[1]).await?;
    assert_eq!(shown(&tx, &federation).await?, (200, vec![0, 1, 3]));

    for index in 0..20 {
        store(
            &mut tx,
            &federation,
            &statement(1000 + index, "flood"),
            &[0],
        )
        .await?;
    }
    let flooder = tx
        .query_one(
            "SELECT COUNT(*), MIN(issued_at) FILTER (WHERE issued_at >= 1000)
             FROM nostr_closure_signatures WHERE federation_id = $1 AND peer_id = 0",
            &[&federation_id],
        )
        .await?;
    let first_signers: i64 = tx
        .query_one(
            "SELECT COUNT(*) FROM nostr_closure_signatures
             WHERE federation_id = $1 AND content = $2",
            &[&federation_id, &first],
        )
        .await?
        .get(0);
    assert_eq!(flooder.get::<_, i64>(0), MAX_STATEMENTS_PER_GUARDIAN);
    assert_eq!(flooder.get::<_, i64>(1), 1005);
    assert_eq!(first_signers, 3, "the flooder's superseded signature goes");
    assert_eq!(
        shown(&tx, &federation).await?,
        (200, vec![0, 1, 3]),
        "a flood never prunes the shown statement"
    );

    let mut ignored = IgnoredEvents::default();
    let late = signed_event(&federation, &statement(300, "late"), &[0]);
    let late_batch = [late.clone()];
    assert_eq!(store_events(&mut tx, &late_batch, &mut ignored).await?, 0);
    assert!(
        ignored.contains(&late.id),
        "a statement pruned on arrival is not checked again"
    );

    for index in 0..16 {
        store(&mut tx, &busy, &statement(10 + index, "old"), &[0, 1, 2]).await?;
    }
    let renewed = statement(400, "new");
    for peer in [0, 1, 2] {
        assert_eq!(store(&mut tx, &busy, &renewed, &[peer]).await?, 1);
    }
    assert_eq!(
        shown(&tx, &busy).await?,
        (400, vec![0, 1, 2]),
        "a newer statement signed one guardian at a time is kept"
    );

    store(&mut tx, &lone, &statement(50, "older"), &[0]).await?;
    store(&mut tx, &lone, &statement(60, "newer"), &[1]).await?;
    assert_eq!(shown(&tx, &lone).await?, (60, vec![1]));
    Ok(())
}
