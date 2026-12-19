use std::str::FromStr;

use axum::body::to_bytes;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fedimint_core::Amount;
use fmo_api_types::{FederationActivity, FederationHealth};

use super::*;

const ID: &str = "4b13a146ee4ba732b2b8914a72a0a2e5873e3e942da2d4eeefd85a5fe41f27ba";

fn fed_id() -> FederationId {
    FederationId::from_str(ID).expect("valid federation ID")
}

fn id_n(n: u32) -> FederationId {
    FederationId::from_str(&format!("{n:064x}")).expect("valid synthetic ID")
}

fn btc_msat(btc: f64) -> Amount {
    Amount::from_msats((btc * 100_000_000_000.0).round() as u64)
}

fn home_data(assets: Option<ActiveAssets>) -> HomePreviewData {
    HomePreviewData {
        observed_federations: 23,
        active_federations: 14,
        offline_federations: 2,
        shut_down_federations: 7,
        active_assets: assets,
        tx_count: 1_194_532,
        tx_volume: btc_msat(147.4462),
    }
}

fn fed_data(
    name: Option<&str>,
    health: FederationHealth,
    shut_down: bool,
    presumed_shut_down: bool,
    deposits: Option<Amount>,
    num_transactions: u64,
    volume_btc: f64,
) -> FederationPreviewData {
    FederationPreviewData {
        id: fed_id(),
        name: name.map(str::to_owned),
        health,
        shut_down,
        presumed_shut_down,
        guardians: 4,
        deposits,
        lifetime: FederationActivity {
            num_transactions,
            amount_transferred: btc_msat(volume_btc),
        },
    }
}

fn preview(title: &str) -> Preview {
    Preview {
        title: title.to_owned(),
        description: "desc".to_owned(),
        canonical_path: "/".to_owned(),
    }
}

async fn response_parts(response: Response) -> (StatusCode, Option<String>, String) {
    let status = response.status();
    let cache_control = response
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("complete body");
    (
        status,
        cache_control,
        String::from_utf8(body.to_vec()).expect("UTF-8"),
    )
}

#[test]
fn routes_match_app_tsx() {
    assert_eq!(page("/"), Some(Page::Home));
    assert_eq!(page("/?utm_source=chat"), Some(Page::Home));
    assert_eq!(page("/#top"), Some(Page::Home));
    for section in &SECTIONS {
        for p in [
            section.path.to_owned(),
            format!("{}/", section.path),
            section.path.to_uppercase(),
            format!("{}?from=2026-01-01", section.path),
        ] {
            assert_eq!(page(&p), Some(Page::Section(section)), "{p}");
        }
    }
    for p in [
        format!("/federations/{ID}"),
        format!("/federations/{ID}/"),
        format!("/FEDERATIONS/{}", ID.to_uppercase()),
        format!("/federations/{ID}/guardians"),
        format!("/federations/{ID}/guardians/"),
        format!("/federations/{ID}/GUARDIANS?guardian=2"),
        format!("/federations/{ID}/reliability"),
        format!("/federations/{ID}/gateways"),
        format!("/federations/{ID}/gateways/v2/"),
        format!("/federations/{ID}/GATEWAYS/V2?window=7d"),
        format!("/federations/{ID}/activity"),
        format!("/federations/{ID}/utxos"),
        format!("/federations/{ID}/assets"),
        format!("/federations/{ID}/config?x=1#section"),
        format!("/federations/{ID}/guardians?utm={}", "a".repeat(5_000)),
    ] {
        assert_eq!(page(&p), Some(Page::Federation(fed_id())), "{p}");
    }
    assert_eq!(
        page(&format!("/?utm={}", "a".repeat(5_000))),
        Some(Page::Home)
    );
    for p in [
        "",
        "//",
        "/index.html",
        "/activities",
        "/activity//",
        "/manifold",
        "/manifold/guardians/02ab",
        "/federations",
        "/federations/",
        "/federations/4b13a146",
        "/federations/not-a-federation-id",
        "//federations/x",
        &format!("/federations/{ID}//"),
        &format!("/federations/{ID}/unknown"),
        &format!("/federations/{ID}/guardians/extra"),
        &format!("/federations/{ID}/guardians//"),
        &format!("/federations/{ID}//guardians"),
        &format!("/federations/{ID}/gateways/v1"),
        &format!("/federations/{ID}/gateways/v3"),
        &format!("/federations/{ID}/gateways/v2/extra"),
        &format!("/federations/{ID}/activity/extra"),
        &format!("/federations/{ID}/{}", "a".repeat(5_000)),
    ] {
        assert_eq!(page(p), None, "{p}");
    }
}

#[tokio::test]
async fn response_codes_and_cache_headers_match_outcomes() {
    let home = home_preview(&home_data(None));
    let tags = render(&home, None);
    assert_eq!(
        response_parts(respond(Outcome::Ready(home), None)).await,
        (StatusCode::OK, None, tags)
    );
    assert_eq!(
        response_parts(respond(Outcome::NotFound, None)).await,
        (StatusCode::OK, None, String::new())
    );
    assert_eq!(
        response_parts(respond(Outcome::Pending, None)).await,
        (StatusCode::OK, Some("no-store".to_owned()), String::new())
    );
    assert_eq!(
        response_parts(respond(Outcome::Failed { retrying: false }, None)).await,
        (StatusCode::SERVICE_UNAVAILABLE, None, String::new())
    );
    assert_eq!(
        response_parts(respond(Outcome::Failed { retrying: true }, None)).await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("no-store".to_owned()),
            String::new()
        )
    );
}

#[test]
fn home_cache_warms_serves_stale_and_backs_off() {
    let cache = LinkPreviewCache::default();
    let t0 = Instant::now();

    assert_eq!(cache.lookup_home(t0), Outcome::Pending);
    assert_eq!(cache.take_next(t0), Next::Home);

    cache.finish_home(Err(anyhow::anyhow!("db down")), t0);
    assert_eq!(
        cache.lookup_home(t0 + Duration::from_secs(1)),
        Outcome::Failed { retrying: false }
    );
    assert_eq!(
        cache.take_next(t0 + Duration::from_secs(1)),
        Next::Wait(ERROR_RETRY_INTERVAL - Duration::from_secs(1))
    );
    let t_retry = t0 + ERROR_RETRY_INTERVAL;
    assert_eq!(
        cache.lookup_home(t_retry),
        Outcome::Failed { retrying: true }
    );
    assert_eq!(cache.take_next(t_retry), Next::Home);

    let first = preview("First");
    let obs = id_n(42);
    cache.finish_home(Ok((first.clone(), vec![obs])), t_retry);
    assert_eq!(
        cache.lookup_home(t_retry + Duration::from_secs(5)),
        Outcome::Ready(first.clone())
    );
    // Observed federations are pre-warmed after home so first shares hit cache.
    assert_eq!(
        cache.take_next(t_retry + Duration::from_secs(5)),
        Next::Federation(obs)
    );
    cache.finish_federation(
        obs,
        Ok(Some(preview("Obs"))),
        t_retry + Duration::from_secs(5),
    );
    assert_eq!(
        cache.lookup_federation(obs, t_retry + Duration::from_secs(5)),
        Outcome::Ready(preview("Obs"))
    );
    assert_eq!(
        cache.take_next(t_retry + Duration::from_secs(5)),
        Next::Wait(REFRESH_INTERVAL - Duration::from_secs(5))
    );

    let t_stale = t_retry + REFRESH_INTERVAL;
    assert_eq!(cache.take_next(t_stale), Next::Home);
    cache.finish_home(Err(anyhow::anyhow!("timeout")), t_stale);
    assert_eq!(
        cache.lookup_home(t_stale + Duration::from_secs(1)),
        Outcome::Ready(first)
    );
    // While home refresh is failing, background pre-warming backs off too.
    assert_eq!(
        cache.take_next(t_stale + Duration::from_secs(1)),
        Next::Wait(ERROR_RETRY_INTERVAL - Duration::from_secs(1))
    );
}

#[test]
fn federation_cache_prioritizes_home_coalesces_and_transitions() {
    let cache = LinkPreviewCache::default();
    let t0 = Instant::now();
    let id = fed_id();

    assert_eq!(cache.lookup_federation(id, t0), Outcome::Pending);
    assert_eq!(cache.lookup_federation(id, t0), Outcome::Pending);
    assert_eq!(cache.take_next(t0), Next::Home);
    cache.finish_home(Ok((preview("Home"), vec![])), t0);
    assert_eq!(cache.take_next(t0), Next::Federation(id));
    assert_eq!(cache.lookup_federation(id, t0), Outcome::Pending);
    assert_eq!(cache.take_next(t0), Next::Wait(REFRESH_INTERVAL));

    cache.finish_federation(id, Ok(None), t0);
    assert_eq!(
        cache.lookup_federation(id, t0 + Duration::from_secs(5)),
        Outcome::NotFound
    );

    let t_recheck = t0 + REFRESH_INTERVAL;
    assert_eq!(cache.lookup_federation(id, t_recheck), Outcome::NotFound);
    cache.finish_home(Ok((preview("Home"), vec![])), t_recheck);
    assert_eq!(cache.take_next(t_recheck), Next::Federation(id));

    let fed = preview("Odin");
    cache.finish_federation(id, Ok(Some(fed.clone())), t_recheck);
    assert_eq!(
        cache.lookup_federation(id, t_recheck + Duration::from_secs(1)),
        Outcome::Ready(fed.clone())
    );

    let t_stale = t_recheck + REFRESH_INTERVAL;
    assert_eq!(
        cache.lookup_federation(id, t_stale),
        Outcome::Ready(fed.clone())
    );
    cache.finish_federation(id, Err(anyhow::anyhow!("timeout")), t_stale);
    assert_eq!(
        cache.lookup_federation(id, t_stale + Duration::from_secs(1)),
        Outcome::Ready(fed)
    );

    cache.finish_federation(id, Ok(None), t_stale + ERROR_RETRY_INTERVAL);
    assert_eq!(
        cache.lookup_federation(id, t_stale + ERROR_RETRY_INTERVAL),
        Outcome::NotFound
    );
}

#[test]
fn federation_queue_and_maps_stay_bounded_and_isolated() {
    let cache = LinkPreviewCache::default();
    let t0 = Instant::now();
    cache.finish_home(Ok((preview("Home"), vec![])), t0);

    for n in 0..(MAX_PENDING_REFRESHES + 20) as u32 {
        assert_eq!(cache.lookup_federation(id_n(n), t0), Outcome::Pending);
    }
    assert_eq!(cache.state().pending.len(), MAX_PENDING_REFRESHES);

    let observed = id_n(9_999);
    cache.finish_federation(observed, Ok(Some(preview("Observed"))), t0);
    for n in 0..(MAX_MISS_ENTRIES + 20) as u32 {
        let res = if n % 2 == 0 {
            Ok(None)
        } else {
            Err(anyhow::anyhow!("boom"))
        };
        cache.finish_federation(id_n(n), res, t0 + Duration::from_secs(u64::from(n)));
    }
    assert_eq!(cache.state().federations.len(), 1);
    assert!(cache.state().federations.contains_key(&observed));
    assert_eq!(cache.state().misses.len(), MAX_MISS_ENTRIES);

    for n in 0..(MAX_FEDERATION_ENTRIES + 10) as u32 {
        cache.finish_federation(
            id_n(100_000 + n),
            Ok(Some(preview("Fed"))),
            t0 + Duration::from_secs(u64::from(n)),
        );
    }
    assert_eq!(cache.state().federations.len(), MAX_FEDERATION_ENTRIES);
}

#[test]
fn amounts_and_counts_format_like_the_site() {
    assert_eq!(btc(Amount::ZERO), "0 BTC");
    assert_eq!(btc(Amount::from_msats(1)), "<0.0001 BTC");
    assert_eq!(btc(Amount::from_msats(4_999_999)), "<0.0001 BTC");
    assert_eq!(btc(Amount::from_msats(5_000_000)), "0.0001 BTC");
    assert_eq!(btc(btc_msat(2.679_712_34)), "2.6797 BTC");
    assert_eq!(btc(btc_msat(147.446_25)), "147.4463 BTC");
    assert_eq!(btc(btc_msat(3.0)), "3 BTC");
    assert_eq!(btc(btc_msat(1_234.5)), "1,234.5 BTC");
    assert_eq!(
        btc(Amount::from_msats(2_100_000_000_000_000_000)),
        "21,000,000 BTC"
    );
    assert_eq!(count(0, "guardian"), "0 guardians");
    assert_eq!(count(1, "transaction"), "1 transaction");
    assert_eq!(count(1_194_532, "transaction"), "1,194,532 transactions");
}

#[test]
fn home_and_federation_previews_label_counts_and_totals() {
    assert_eq!(
        home_preview(&home_data(Some(ActiveAssets { held: btc_msat(2.6797), reporting: 14, unknown: 0 }))),
        Preview {
            title: "Fedimint Observer".to_owned(),
            description: "23 observed public federations (14 active, 2 offline, 7 shut down) · 2.6797 BTC reported by active federations · 1,194,532 lifetime transactions worth 147.4462 BTC".to_owned(),
            canonical_path: "/".to_owned(),
        }
    );
    assert_eq!(
        home_preview(&home_data(Some(ActiveAssets { held: btc_msat(2.6797), reporting: 12, unknown: 2 }))).description,
        "23 observed public federations (14 active, 2 offline, 7 shut down) · 2.6797 BTC reported (12 of 14 active) · 1,194,532 lifetime transactions worth 147.4462 BTC"
    );
    assert_eq!(
        home_preview(&home_data(None)).description,
        "23 observed public federations (14 active, 2 offline, 7 shut down) · 1,194,532 lifetime transactions worth 147.4462 BTC"
    );
    assert_eq!(
        home_preview(&HomePreviewData {
            observed_federations: 0,
            active_federations: 0,
            offline_federations: 0,
            shut_down_federations: 0,
            active_assets: Some(ActiveAssets {
                held: Amount::ZERO,
                reporting: 0,
                unknown: 0
            }),
            tx_count: 0,
            tx_volume: Amount::ZERO,
        })
        .description,
        "0 observed public federations · 0 BTC reported · No lifetime transactions yet"
    );

    assert_eq!(
        federation_preview(&fed_data(Some("Odin Federation"), FederationHealth::Online, false, false, Some(btc_msat(0.5234)), 12_345, 3.21)),
        Preview {
            title: "Odin Federation · Fedimint federation".to_owned(),
            description: "Online · 4 guardians · 0.5234 BTC reported · 12,345 lifetime transactions worth 3.21 BTC (all recorded, unfiltered)".to_owned(),
            canonical_path: format!("/federations/{ID}"),
        }
    );
    let degraded = federation_preview(&FederationPreviewData {
        guardians: 1,
        ..fed_data(
            None,
            FederationHealth::Degraded,
            false,
            false,
            Some(btc_msat(0.5234)),
            0,
            0.0,
        )
    });
    assert_eq!(degraded.title, "Unnamed Fedimint federation");
    assert_eq!(
        degraded.description,
        "Degraded · 1 guardian · 0.5234 BTC reported · No recorded transactions yet"
    );
    assert_eq!(
        federation_preview(&fed_data(Some("Odin"), FederationHealth::Offline, true, false, Some(btc_msat(0.5234)), 321, 1.5)).description,
        "Shut down · 4 guardians · 321 lifetime transactions worth 1.5 BTC (all recorded, unfiltered)"
    );
    assert_eq!(
        federation_preview(&fed_data(Some("Odin"), FederationHealth::Offline, true, true, None, 321, 1.5)).description,
        "Presumed shut down · 4 guardians · 321 lifetime transactions worth 1.5 BTC (all recorded, unfiltered)"
    );
}

#[test]
fn names_escaping_canonical_url_and_public_origin() {
    assert_eq!(
        display_name("  Odin \n\t Federation\u{7} "),
        Some("Odin Federation".to_owned())
    );
    assert_eq!(display_name(" \n "), None);
    let shortened = display_name(&"x".repeat(MAX_NAME_CHARS + 10)).expect("a name");
    assert_eq!(shortened.chars().count(), MAX_NAME_CHARS);
    assert!(shortened.ends_with('…'));

    assert_eq!(
        render(&preview("\"><script>alert('x')</script>&"), None),
        "<meta property=\"og:title\" content=\"&quot;&gt;&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;&amp;\" />\n\
         <meta property=\"og:description\" content=\"desc\" />\n"
    );

    let fed = federation_preview(&fed_data(
        Some("Odin"),
        FederationHealth::Online,
        false,
        false,
        None,
        1,
        0.1,
    ));
    let tags = render(&fed, Some("https://observer.example.com"));
    assert!(tags.contains(&format!(
        "<meta property=\"og:url\" content=\"https://observer.example.com/federations/{ID}\" />"
    )));
    assert!(tags.contains("<meta property=\"og:image\" content=\"https://observer.example.com/og-image.png\" />\n<meta property=\"og:image:width\" content=\"1200\" />\n<meta property=\"og:image:height\" content=\"630\" />\n<meta property=\"og:image:alt\" content=\"Fedimint Observer, public federation monitor\" />"));

    let cache = LinkPreviewCache::default();
    let Some(Page::Federation(upper)) = page(&format!("/federations/{}", ID.to_uppercase())) else {
        panic!("expected federation page");
    };
    cache.finish_federation(upper, Ok(Some(fed.clone())), Instant::now());
    assert_eq!(
        cache.lookup_federation(fed_id(), Instant::now()),
        Outcome::Ready(fed)
    );

    assert_eq!(
        public_origin("https://observer.example.com/").expect("origin"),
        "https://observer.example.com"
    );
    assert_eq!(
        public_origin("http://127.0.0.1:8080").expect("origin"),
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
            &[&fed_id().consensus_encode_to_vec()],
        )
        .await?;

    let observed = lifetime_activity(&connection, fed_id()).await?;
    assert_eq!(observed.num_transactions, 12_345);
    assert_eq!(observed.amount_transferred, Amount::from_msats(321_000));

    let unseen = lifetime_activity(&connection, FederationId::from_str(&"ab".repeat(32))?).await?;
    assert_eq!(unseen.num_transactions, 0);
    assert_eq!(unseen.amount_transferred, Amount::ZERO);
    Ok(())
}
