use super::*;

#[test]
fn shared_file_preserves_each_federations_lenient_fields() {
    let a: FederationId = "01".repeat(32).parse().unwrap();
    let b: FederationId = "02".repeat(32).parse().unwrap();
    let body = serde_json::to_vec(&serde_json::json!({a.to_string(): {"enabled":"true", "ignored": 5}, b.to_string(): {"name":"Second"}})).unwrap();
    assert_eq!(
        select_override(serde_json::from_slice(&body).unwrap(), a).unwrap(),
        BTreeMap::from([("enabled".into(), true.into())])
    );
    assert_eq!(
        select_override(serde_json::from_slice(&body).unwrap(), b).unwrap(),
        BTreeMap::from([("name".into(), "Second".into())])
    );
}

#[tokio::test]
async fn missing_first_entry_still_caches_the_shared_file() {
    let a: FederationId = "01".repeat(32).parse().unwrap();
    let b: FederationId = "02".repeat(32).parse().unwrap();
    let body = serde_json::to_vec(&serde_json::json!({b.to_string(): {"name":"Second"}})).unwrap();
    let cache = MetaOverrideCache::default();
    let url = "https://invalid.invalid/shared.json";
    assert!(cache.cache_document(url, body, a).await.is_err());
    assert_eq!(
        cache.fetch_meta_cached(url, b).await.unwrap()["name"],
        "Second"
    );
}

fn response_with_chunks(
    chunks: impl futures::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static,
) -> reqwest::Response {
    axum::http::Response::new(reqwest::Body::wrap_stream(chunks)).into()
}

#[tokio::test(start_paused = true)]
async fn slow_setup_and_body_share_one_deadline() {
    let start = tokio::time::Instant::now();
    let result = download_override(async {
        tokio::time::sleep(Duration::from_secs(4)).await;
        Ok(response_with_chunks(futures::stream::once(async {
            tokio::time::sleep(Duration::from_secs(7)).await;
            Ok(vec![1])
        })))
    })
    .await;
    assert!(result.unwrap_err().is::<tokio::time::error::Elapsed>());
    assert_eq!(start.elapsed(), OVERRIDE_FETCH_TIMEOUT);
}

#[tokio::test]
async fn stream_accepts_one_mib_but_rejects_a_chunk_past_the_limit() {
    for extra in [0, 1] {
        let chunks = [
            Ok(vec![0; MAX_META_OVERRIDE_BYTES - 1]),
            Ok(vec![0; 1 + extra]),
        ];
        let result =
            download_override(async { Ok(response_with_chunks(futures::stream::iter(chunks))) })
                .await;
        if extra == 0 {
            assert_eq!(result.unwrap().len(), MAX_META_OVERRIDE_BYTES)
        } else {
            assert!(result.unwrap_err().to_string().contains("larger than"));
        }
    }
}

#[tokio::test]
async fn seventeenth_document_evicts_an_older_entry() {
    let fed: FederationId = "01".repeat(32).parse().unwrap();
    let body = serde_json::to_vec(&serde_json::json!({fed.to_string():{}})).unwrap();
    let cache = MetaOverrideCache::default();
    for i in 0..17 {
        cache
            .cache_document(&format!("https://invalid.invalid/{i}"), body.clone(), fed)
            .await
            .unwrap();
    }
    let files = cache.override_files.read().await;
    assert_eq!(files.len(), 16);
    assert!(files.contains_key("https://invalid.invalid/16"));
}
