use std::str::FromStr;

use axum::body::to_bytes;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fedimint_core::Amount;
use fmo_api_types::{
    FederationActivity, FederationHealth, FederationRating, FederationSummary, FedimintTotals,
};

use super::*;

const ID: &str = "4b13a146ee4ba732b2b8914a72a0a2e5873e3e942da2d4eeefd85a5fe41f27ba";
const NOW: u64 = 1_800_000_000;

fn federation_id() -> FederationId {
    FederationId::from_str(ID).expect("valid federation ID")
}

fn btc_msat(btc: f64) -> Amount {
    Amount::from_msats((btc * 100_000_000_000.0).round() as u64)
}

fn totals(active_assets: Option<Amount>) -> FedimintTotals {
    FedimintTotals {
        federations: 23,
        observed_federations: Some(23),
        active_federations: Some(14),
        offline_federations: Some(0),
        tx_volume: btc_msat(147.4462),
        tx_count: 1_194_532,
        active_assets,
        active_assets_unknown: Some(0),
        active_assets_reporting: Some(14),
        recent_activity: Vec::new(),
        activity_today: None,
        recent_months: Vec::new(),
        activity_pending: false,
        custody_history: Vec::new(),
    }
}

fn summary(name: Option<&str>, health: FederationHealth, expiry: Option<u64>) -> FederationSummary {
    FederationSummary {
        id: federation_id(),
        name: name.map(str::to_owned),
        last_7d_activity: Vec::new(),
        deposits: Some(btc_msat(0.5234)),
        first_session_timestamp: None,
        last_session_timestamp: None,
        invite: String::new(),
        nostr_votes: FederationRating {
            count: 0,
            avg: None,
        },
        health,
        expiry_timestamp: expiry,
        presumed_shut_down_since: None,
        successor: None,
        successor_id: None,
        successor_name: None,
        module_kinds: None,
        network: None,
    }
}

fn lifetime(transactions: u64, volume_btc: f64) -> FederationActivity {
    FederationActivity {
        num_transactions: transactions,
        amount_transferred: btc_msat(volume_btc),
    }
}

#[test]
fn home_and_federation_paths_have_their_own_preview() {
    assert_eq!(page("/"), Some(Page::Home));
    assert_eq!(page("/?utm_source=chat"), Some(Page::Home));
    assert_eq!(
        page(&format!("/federations/{ID}")),
        Some(Page::Federation(federation_id()))
    );
    assert_eq!(
        page(&format!("/federations/{ID}/guardians?guardian=2")),
        Some(Page::Federation(federation_id()))
    );
    assert_eq!(
        page(&format!("/federations/{}", ID.to_uppercase())),
        Some(Page::Federation(federation_id()))
    );
}

#[test]
fn other_paths_keep_the_generic_preview() {
    for path in [
        "",
        "/index.html",
        "/activities",
        "/manifold",
        "/manifold/guardians/02ab",
        "/federations",
        "/federations/",
        "/federations/4b13a146",
        "/federations/not-a-federation-id",
        "//federations/x",
    ] {
        assert_eq!(page(path), None, "{path}");
    }
}

#[test]
fn pages_without_figures_have_a_preview_of_their_own() {
    for section in &SECTIONS {
        assert_eq!(page(section.path), Some(Page::Section(section)));
        assert_eq!(
            page(&format!("{}?from=2026-01-01", section.path)),
            Some(Page::Section(section))
        );
    }
}

#[test]
fn a_long_query_or_subpage_keeps_the_page_identity() {
    let long = "a".repeat(5_000);
    assert_eq!(page(&format!("/?utm={long}")), Some(Page::Home));
    for path in [
        format!("/federations/{ID}?utm={long}"),
        format!("/federations/{ID}/{long}"),
    ] {
        assert_eq!(page(&path), Some(Page::Federation(federation_id())));
    }
}

async fn status_and_body(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("a complete body");
    (
        status,
        String::from_utf8(body.to_vec()).expect("UTF-8 tags"),
    )
}

#[tokio::test]
async fn a_failed_lookup_answers_503_without_a_body() {
    let failed = respond(Page::Home, Err(anyhow::anyhow!("connection refused")), None);
    assert_eq!(
        status_and_body(failed).await,
        (StatusCode::SERVICE_UNAVAILABLE, String::new())
    );

    let unobserved = respond(Page::Federation(federation_id()), Ok(None), None);
    assert_eq!(
        status_and_body(unobserved).await,
        (StatusCode::OK, String::new())
    );

    let home = home_preview(&totals(None));
    let tags = render(&home, None);
    let found = respond(Page::Home, Ok(Some(home)), None);
    assert_eq!(status_and_body(found).await, (StatusCode::OK, tags));
}

#[test]
fn amounts_read_like_the_site() {
    assert_eq!(btc(Amount::ZERO), "0 BTC");
    assert_eq!(btc(Amount::from_msats(1)), "<0.0001 BTC");
    assert_eq!(btc(Amount::from_msats(4_999_999)), "<0.0001 BTC");
    assert_eq!(btc(Amount::from_msats(5_000_000)), "0.0001 BTC");
    assert_eq!(btc(btc_msat(2.679_712_34)), "2.6797 BTC");
    assert_eq!(btc(btc_msat(147.446_25)), "147.4463 BTC");
    assert_eq!(btc(btc_msat(3.21)), "3.21 BTC");
    assert_eq!(btc(btc_msat(3.0)), "3 BTC");
    assert_eq!(btc(btc_msat(1_234.5)), "1,234.5 BTC");
    assert_eq!(
        btc(Amount::from_msats(2_100_000_000_000_000_000)),
        "21,000,000 BTC"
    );
}

#[test]
fn counts_are_grouped_and_pluralized() {
    assert_eq!(count(0, "guardian"), "0 guardians");
    assert_eq!(count(1, "transaction"), "1 transaction");
    assert_eq!(count(999, "transaction"), "999 transactions");
    assert_eq!(count(1_000, "transaction"), "1,000 transactions");
    assert_eq!(count(1_194_532, "transaction"), "1,194,532 transactions");
}

#[test]
fn the_home_preview_sums_up_the_public_federations() {
    assert_eq!(
        home_preview(&totals(Some(btc_msat(2.6797)))),
        Preview {
            title: "Fedimint Observer".to_owned(),
            description: "14 active public federations · 2.6797 BTC reported · 1,194,532 transactions worth 147.4462 BTC".to_owned(),
            canonical_path: "/".to_owned(),
        }
    );
    assert_eq!(
        home_preview(&totals(None)).description,
        "14 active public federations · 1,194,532 transactions worth 147.4462 BTC"
    );
    let older = FedimintTotals {
        active_federations: None,
        ..totals(None)
    };
    assert_eq!(
        home_preview(&older).description,
        "23 public federations · 1,194,532 transactions worth 147.4462 BTC"
    );
}

#[test]
fn a_federation_preview_gives_status_size_funds_and_activity() {
    let online = federation_preview(
        &summary(Some("Odin Federation"), FederationHealth::Online, None),
        4,
        lifetime(12_345, 3.21),
        NOW,
    );
    assert_eq!(
        online,
        Preview {
            title: "Odin Federation · Fedimint federation".to_owned(),
            description:
                "Online · 4 guardians · 0.5234 BTC reported · 12,345 transactions worth 3.21 BTC"
                    .to_owned(),
            canonical_path: format!("/federations/{ID}"),
        }
    );

    let degraded = federation_preview(
        &summary(None, FederationHealth::Degraded, Some(NOW + 1)),
        1,
        lifetime(0, 0.0),
        NOW,
    );
    assert_eq!(degraded.title, "Unnamed Fedimint federation");
    assert_eq!(
        degraded.description,
        "Degraded · 1 guardian · 0.5234 BTC reported · No transactions yet"
    );

    let shut_down = federation_preview(
        &summary(
            Some("Odin Federation"),
            FederationHealth::Offline,
            Some(NOW),
        ),
        6,
        lifetime(321, 1.5),
        NOW,
    );
    assert_eq!(
        shut_down.description,
        "Shut down · 6 guardians · 321 transactions worth 1.5 BTC"
    );

    let presumed = federation_preview(
        &FederationSummary {
            presumed_shut_down_since: Some(NOW - 1),
            ..summary(Some("Odin Federation"), FederationHealth::Offline, None)
        },
        6,
        lifetime(321, 1.5),
        NOW,
    );
    assert_eq!(
        presumed.description,
        "Presumed shut down · 6 guardians · 321 transactions worth 1.5 BTC"
    );
}

#[test]
fn untrusted_names_are_cleaned_and_shortened() {
    assert_eq!(
        display_name("  Odin \n\t Federation\u{7} "),
        Some("Odin Federation".to_owned())
    );
    assert_eq!(display_name(" \n "), None);
    let long = "x".repeat(MAX_NAME_CHARS + 10);
    let shortened = display_name(&long).expect("a name");
    assert_eq!(shortened.chars().count(), MAX_NAME_CHARS);
    assert!(shortened.ends_with('…'));
    assert_eq!(
        display_name(&"é".repeat(MAX_NAME_CHARS)),
        Some("é".repeat(MAX_NAME_CHARS))
    );
}

#[test]
fn tags_escape_untrusted_text() {
    let preview = Preview {
        title: "\"><script>alert('x')</script>&".to_owned(),
        description: "Online".to_owned(),
        canonical_path: "/".to_owned(),
    };
    assert_eq!(
        render(&preview, None),
        "<meta property=\"og:title\" content=\"&quot;&gt;&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;&amp;\" />\n\
         <meta property=\"og:description\" content=\"Online\" />\n"
    );
}

#[test]
fn a_public_origin_adds_absolute_page_and_image_urls() {
    let preview = Preview {
        title: "Odin Federation".to_owned(),
        description: "Online".to_owned(),
        canonical_path: format!("/federations/{ID}"),
    };
    let tags = render(&preview, Some("https://observer.example.com"));
    assert!(tags.contains(&format!(
        "<meta property=\"og:url\" content=\"https://observer.example.com/federations/{ID}\" />"
    )));
    assert!(tags.contains(
        "<meta property=\"og:image\" content=\"https://observer.example.com/og-image.png\" />\n\
         <meta property=\"og:image:width\" content=\"1200\" />\n\
         <meta property=\"og:image:height\" content=\"630\" />\n\
         <meta property=\"og:image:alt\" content=\"Fedimint Observer, public federation monitor\" />"
    ));
}

#[test]
fn the_public_url_must_be_an_origin() {
    assert_eq!(
        public_origin("https://observer.example.com").expect("an origin"),
        "https://observer.example.com"
    );
    assert_eq!(
        public_origin("https://observer.example.com/").expect("an origin"),
        "https://observer.example.com"
    );
    assert_eq!(
        public_origin("http://127.0.0.1:8080").expect("an origin"),
        "http://127.0.0.1:8080"
    );
    for invalid in [
        "observer.example.com",
        "ftp://observer.example.com",
        "https://observer.example.com/app",
        "https://observer.example.com/?x=1",
        "https://observer.example.com/#top",
        "https://user:secret@observer.example.com",
    ] {
        assert!(public_origin(invalid).is_err(), "{invalid}");
    }
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_lifetime_activity_reads_the_federation_totals_row() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federation_totals(
                 federation_id BYTEA PRIMARY KEY,
                 tx_count BIGINT NOT NULL,
                 tx_volume_msat BIGINT NOT NULL
             )",
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_totals VALUES ($1, 12345, 321000)",
            &[&federation_id().consensus_encode_to_vec()],
        )
        .await?;

    let observed = lifetime_activity(&connection, federation_id()).await?;
    assert_eq!(observed.num_transactions, 12_345);
    assert_eq!(observed.amount_transferred, Amount::from_msats(321_000));

    let unseen = lifetime_activity(&connection, FederationId::from_str(&"ab".repeat(32))?).await?;
    assert_eq!(unseen.num_transactions, 0);
    assert_eq!(unseen.amount_transferred, Amount::ZERO);
    Ok(())
}
