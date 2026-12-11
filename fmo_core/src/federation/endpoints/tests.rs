use std::collections::BTreeMap;
use std::str::FromStr;

use fedimint_core::config::{FederationId, GlobalClientConfig, PeerUrl};
use fedimint_core::module::CoreConsensusVersion;
use fedimint_core::net::api_announcement::ApiAnnouncement;
use fedimint_core::secp256k1::{Keypair, PublicKey, SecretKey, SECP256K1};
use fedimint_core::util::SafeUrl;
use fedimint_core::PeerId;

use super::*;

fn generate_test_guardian(seed: u8) -> (PeerId, SecretKey, Keypair, PublicKey) {
    let mut key_bytes = [1u8; 32];
    key_bytes[0] = seed.wrapping_add(1);
    let sk = SecretKey::from_slice(&key_bytes).expect("valid secret key");
    let keypair = Keypair::from_secret_key(SECP256K1, &sk);
    let pk = PublicKey::from_keypair(&keypair);
    (PeerId::from(seed as u16), sk, keypair, pk)
}

fn sample_global_config(
    peers: &[(PeerId, PublicKey, SafeUrl)],
) -> (FederationId, GlobalClientConfig) {
    let mut api_endpoints = BTreeMap::new();
    let mut broadcast_public_keys = BTreeMap::new();

    for (peer_id, pk, url) in peers {
        api_endpoints.insert(
            *peer_id,
            PeerUrl {
                url: url.clone(),
                name: format!("guardian_{peer_id}"),
            },
        );
        broadcast_public_keys.insert(*peer_id, *pk);
    }

    let global = GlobalClientConfig {
        api_endpoints,
        broadcast_public_keys: Some(broadcast_public_keys),
        consensus_version: CoreConsensusVersion::new(0, 0),
        meta: BTreeMap::new(),
    };

    let fed_id = global.calculate_federation_id();
    (fed_id, global)
}

#[test]
fn signed_rotation_overrides_only_target_and_keeps_canonical_identity() {
    let (p0, _, k0, pk0) = generate_test_guardian(0);
    let (p1, _, _k1, pk1) = generate_test_guardian(1);

    let url0_initial = SafeUrl::from_str("ws://guardian0.example.com:8173").unwrap();
    let url1_initial = SafeUrl::from_str("ws://guardian1.example.com:8173").unwrap();

    let (fed_id, config) = sample_global_config(&[
        (p0, pk0, url0_initial.clone()),
        (p1, pk1, url1_initial.clone()),
    ]);
    assert_eq!(
        latest_api_peers(&config, None).get(&p0),
        Some(&url0_initial)
    );

    let url0_migrated = SafeUrl::from_str("wss://guardian0-new.example.com:8173").unwrap();
    let signed0 = ApiAnnouncement::new(url0_migrated.clone(), 10).sign(SECP256K1, &k0);
    let (updated, changed) = verify_and_merge_announcements(
        fed_id,
        &config,
        &BTreeMap::new(),
        &BTreeMap::from([(p0, signed0)]),
    );

    assert!(changed);
    let active = latest_api_peers(&config, Some(&updated));
    assert_eq!(active.get(&p0), Some(&url0_migrated));
    assert_eq!(active.get(&p1), Some(&url1_initial));
    assert_eq!(config.calculate_federation_id(), fed_id);
    assert_eq!(
        config.api_endpoints.get(&p0).map(|e| &e.url),
        Some(&url0_initial)
    );
}

#[test]
fn strictly_higher_nonces_replace_routes_without_stale_downgrade() {
    let (peer, _, keypair, public_key) = generate_test_guardian(0);
    let canonical_url = SafeUrl::from_str("wss://canonical.example.com:8173").unwrap();
    let (federation_id, config) = sample_global_config(&[(peer, public_key, canonical_url)]);

    let v10_url = SafeUrl::from_str("wss://guardian-v10.example.com:8173").unwrap();
    let v10 = ApiAnnouncement::new(v10_url.clone(), 10).sign(SECP256K1, &keypair);
    let (current, changed) = verify_and_merge_announcements(
        federation_id,
        &config,
        &BTreeMap::new(),
        &[(peer, v10.clone())].into_iter().collect(),
    );
    assert!(changed);

    let equal = ApiAnnouncement::new(
        SafeUrl::from_str("wss://equal.example.com:8173").unwrap(),
        10,
    )
    .sign(SECP256K1, &keypair);
    let (after_equal, equal_changed) = verify_and_merge_announcements(
        federation_id,
        &config,
        &current,
        &[(peer, equal)].into_iter().collect(),
    );
    assert!(!equal_changed);
    assert_eq!(
        after_equal.get(&peer).map(VerifiedRoute::url),
        Some(&v10_url)
    );

    let lower = ApiAnnouncement::new(
        SafeUrl::from_str("wss://lower.example.com:8173").unwrap(),
        5,
    )
    .sign(SECP256K1, &keypair);
    let (after_lower, lower_changed) = verify_and_merge_announcements(
        federation_id,
        &config,
        &after_equal,
        &[(peer, lower)].into_iter().collect(),
    );
    assert!(!lower_changed);
    assert_eq!(
        after_lower.get(&peer).map(VerifiedRoute::url),
        Some(&v10_url)
    );

    let v20_url = SafeUrl::from_str("wss://guardian-v20.example.com:8173").unwrap();
    let v20 = ApiAnnouncement::new(v20_url.clone(), 20).sign(SECP256K1, &keypair);
    let (updated, upgraded) = verify_and_merge_announcements(
        federation_id,
        &config,
        &after_lower,
        &[(peer, v20)].into_iter().collect(),
    );
    assert!(upgraded);
    let route = updated.get(&peer).unwrap();
    assert_eq!(route.url(), &v20_url);
    assert_eq!(route.nonce(), 20);

    let (_, stale_replayed) = verify_and_merge_announcements(
        federation_id,
        &config,
        &updated,
        &[(peer, v10)].into_iter().collect(),
    );
    assert!(!stale_replayed);
}

#[test]
fn forged_announcements_are_ignored_without_blocking_valid_peers() {
    let (p0, _, k0, pk0) = generate_test_guardian(0);
    let (p1, _, k1, pk1) = generate_test_guardian(1);
    let (fed_id, config) = sample_global_config(&[
        (
            p0,
            pk0,
            SafeUrl::from_str("ws://g0.example.com:8173").unwrap(),
        ),
        (
            p1,
            pk1,
            SafeUrl::from_str("ws://g1.example.com:8173").unwrap(),
        ),
    ]);

    let forged_high = ApiAnnouncement::new(
        SafeUrl::from_str("ws://forged.example.com:8173").unwrap(),
        100,
    )
    .sign(SECP256K1, &k1);
    let (empty_after_forged, changed) = verify_and_merge_announcements(
        fed_id,
        &config,
        &BTreeMap::new(),
        &BTreeMap::from([(p0, forged_high.clone())]),
    );
    assert!(!changed);
    assert!(empty_after_forged.is_empty());

    let url0_v2 = SafeUrl::from_str("ws://g0-v2.example.com:8173").unwrap();
    let url1_v5 = SafeUrl::from_str("ws://g1-v5.example.com:8173").unwrap();
    let mut updated = GuardianEndpointsMap::new();
    let mut any_changed = false;
    for response in [
        BTreeMap::from([(p0, forged_high.clone())]),
        BTreeMap::from([
            (
                p0,
                ApiAnnouncement::new(url0_v2.clone(), 2).sign(SECP256K1, &k0),
            ),
            (
                p1,
                ApiAnnouncement::new(url1_v5.clone(), 5).sign(SECP256K1, &k1),
            ),
        ]),
    ] {
        let (next, response_changed) =
            verify_and_merge_announcements(fed_id, &config, &updated, &response);
        updated = next;
        any_changed |= response_changed;
    }

    assert!(any_changed);
    assert_eq!(updated.get(&p0).map(VerifiedRoute::url), Some(&url0_v2));
    assert_eq!(updated.get(&p1).map(VerifiedRoute::url), Some(&url1_v5));

    let (after_forged, forged_changed) = verify_and_merge_announcements(
        fed_id,
        &config,
        &updated,
        &BTreeMap::from([(p0, forged_high)]),
    );
    assert!(!forged_changed);
    let route = after_forged.get(&p0).unwrap();
    assert_eq!(route.url(), &url0_v2);
    assert_eq!(route.nonce(), 2);
    assert_eq!(
        latest_api_peers(&config, Some(&after_forged)).get(&p0),
        Some(&url0_v2)
    );
}

#[test]
fn unsupported_and_gateway_only_transports_are_rejected() {
    let (p0, _, k0, pk0) = generate_test_guardian(0);
    let canonical_url = SafeUrl::from_str("wss://guardian0.example.com:8173").unwrap();
    let (fed_id, config) = sample_global_config(&[(p0, pk0, canonical_url.clone())]);

    for bad_url in [
        "ftp://guardian0.example.com:8173",
        "https://guardian0.example.com/api",
    ] {
        let signed =
            ApiAnnouncement::new(SafeUrl::from_str(bad_url).unwrap(), 10).sign(SECP256K1, &k0);
        let (updated, changed) = verify_and_merge_announcements(
            fed_id,
            &config,
            &BTreeMap::new(),
            &BTreeMap::from([(p0, signed)]),
        );
        assert!(!changed, "{bad_url} must be rejected");
        assert_eq!(
            latest_api_peers(&config, Some(&updated)).get(&p0),
            Some(&canonical_url)
        );
    }
}

#[test]
fn federation_without_broadcast_keys_keeps_canonical_routes() {
    let (p0, _, k0, _) = generate_test_guardian(0);

    let url0 = SafeUrl::from_str("ws://guardian0.example.com:8173").unwrap();
    let global = GlobalClientConfig {
        api_endpoints: [(
            p0,
            PeerUrl {
                url: url0.clone(),
                name: "g0".into(),
            },
        )]
        .into_iter()
        .collect(),
        broadcast_public_keys: None,
        consensus_version: CoreConsensusVersion::new(0, 0),
        meta: BTreeMap::new(),
    };
    let fed_id = global.calculate_federation_id();

    let signed = ApiAnnouncement::new(SafeUrl::from_str("ws://new.example.com:8173").unwrap(), 10)
        .sign(SECP256K1, &k0);

    let (updated, changed) = verify_and_merge_announcements(
        fed_id,
        &global,
        &BTreeMap::new(),
        &BTreeMap::from([(p0, signed)]),
    );

    assert!(!changed);
    assert_eq!(
        latest_api_peers(&global, Some(&updated)).get(&p0),
        Some(&url0)
    );
}

#[test]
fn replica_restore_reverifies_signatures_and_preserves_newest_nonce() {
    let (p0, _, k0, pk0) = generate_test_guardian(0);
    let (p1, _, _, pk1) = generate_test_guardian(1);
    let (_, _, attacker, _) = generate_test_guardian(2);

    let url0 = SafeUrl::from_str("ws://guardian0.example.com:8173").unwrap();
    let url1 = SafeUrl::from_str("ws://guardian1.example.com:8173").unwrap();
    let (fed_id, config) = sample_global_config(&[(p0, pk0, url0), (p1, pk1, url1)]);

    let valid_signed =
        ApiAnnouncement::new(SafeUrl::from_str("ws://valid.example.com:8173").unwrap(), 5)
            .sign(SECP256K1, &k0);
    let forged_signed = ApiAnnouncement::new(
        SafeUrl::from_str("ws://forged.example.com:8173").unwrap(),
        6,
    )
    .sign(SECP256K1, &attacker);

    let stored = BTreeMap::from([(p0, valid_signed), (p1, forged_signed)]);
    let (verified, changed) =
        verify_and_merge_announcements(fed_id, &config, &BTreeMap::new(), &stored);
    assert!(changed);
    assert_eq!(verified.len(), 1);
    assert_eq!(verified.get(&p0).map(VerifiedRoute::nonce), Some(5));

    let stale = ApiAnnouncement::new(SafeUrl::from_str("ws://stale.example.com:8173").unwrap(), 4)
        .sign(SECP256K1, &k0);
    let (restored, changed) = verify_and_merge_announcements(
        fed_id,
        &config,
        &verified,
        &[(p0, stale)].into_iter().collect(),
    );
    assert!(!changed);
    assert_eq!(restored, verified);
}

#[test]
fn public_guardian_cannot_announce_a_non_public_address() {
    let (p0, _, k0, pk0) = generate_test_guardian(0);
    let (fed_id, config) = sample_global_config(&[(
        p0,
        pk0,
        SafeUrl::from_str("wss://guardian0.example.com/").unwrap(),
    )]);
    let announce = |url: &str| {
        let signed = ApiAnnouncement::new(SafeUrl::from_str(url).unwrap(), 1).sign(SECP256K1, &k0);
        verify_and_merge_announcements(
            fed_id,
            &config,
            &BTreeMap::new(),
            &BTreeMap::from([(p0, signed)]),
        )
        .1
    };

    for url in [
        "ws://127.0.0.1:8173/",
        "ws://2130706433:8173/",
        "wss://10.0.0.5/",
        "ws://169.254.169.254/latest/meta-data/",
        "ws://[::1]:8173/",
        "ws://[::ffff:192.168.1.1]/",
        "ws://localhost:8173/",
        "ws://admin.LOCALHOST./",
    ] {
        assert!(!announce(url), "{url} must be rejected");
    }
    for url in [
        "wss://guardian0-new.example.com/",
        "ws://1.1.1.1:8173/",
        "iroh://4ezhsc3hwr4q6n6r4h4yt4uf7pdazkbl2yoyevvwz5dcp7un6wka",
    ] {
        assert!(announce(url), "{url} must be accepted");
    }
}

#[test]
fn private_guardian_may_announce_another_private_address() {
    let (p0, _, k0, pk0) = generate_test_guardian(0);
    let (fed_id, config) =
        sample_global_config(&[(p0, pk0, SafeUrl::from_str("ws://127.0.0.1:8173/").unwrap())]);
    let signed = ApiAnnouncement::new(SafeUrl::from_str("ws://127.0.0.1:9173/").unwrap(), 1)
        .sign(SECP256K1, &k0);
    let (_, changed) = verify_and_merge_announcements(
        fed_id,
        &config,
        &BTreeMap::new(),
        &BTreeMap::from([(p0, signed)]),
    );
    assert!(changed);
}
