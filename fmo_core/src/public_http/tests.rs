use super::*;

#[tokio::test]
async fn prepare_only_credential_free_public_https() {
    for url in [
        "http://8.8.8.8",
        "https://username@8.8.8.8",
        "https://127.0.0.1",
        "https://[::1]",
    ] {
        assert!(request(
            reqwest::Method::GET,
            url.parse().unwrap(),
            Duration::from_secs(1)
        )
        .await
        .is_err());
    }
    let url = "https://8.8.8.8/shared.json?lang=en";
    let request = request(
        reqwest::Method::GET,
        url.parse().unwrap(),
        Duration::from_secs(1),
    )
    .await
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(request.url().as_str(), url);
}
