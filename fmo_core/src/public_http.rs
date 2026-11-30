use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{ensure, Context};

use crate::public_address::public_ip;

/// Build a request pinned to verified public HTTPS addresses for this exact
/// URL.
pub async fn request(
    method: reqwest::Method,
    url: reqwest::Url,
    timeout: Duration,
) -> anyhow::Result<reqwest::RequestBuilder> {
    ensure!(url.scheme() == "https", "Expected a public HTTPS URL");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "URLs with credentials are not supported"
    );
    let host = url.host_str().context("URL has no host")?;
    let port = url.port_or_known_default().context("URL has no port")?;
    let addresses = if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tokio::net::lookup_host((host, port)),
        )
        .await??
        .collect::<Vec<_>>()
    };
    ensure!(
        !addresses.is_empty() && addresses.iter().all(|address| public_ip(address.ip())),
        "Host does not resolve exclusively to public addresses"
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(timeout)
        .resolve_to_addrs(host, &addresses)
        .build()?;
    Ok(client.request(method, url))
}

#[cfg(test)]
mod tests;
