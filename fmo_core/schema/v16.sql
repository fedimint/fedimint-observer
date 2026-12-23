-- One row per guardian signature over a closure statement (Nostr kind 38174),
-- so a statement republished in many events is stored once per guardian.
CREATE TABLE nostr_closure_signatures (
    federation_id BYTEA NOT NULL REFERENCES federations (federation_id),
    content_hash BYTEA NOT NULL,
    peer_id INTEGER NOT NULL,
    content TEXT NOT NULL,
    issued_at BIGINT NOT NULL,
    signature BYTEA NOT NULL,
    event_id BYTEA NOT NULL,
    fetch_time TIMESTAMP NOT NULL,
    PRIMARY KEY (federation_id, content_hash, peer_id)
);

INSERT INTO schema_version(version) VALUES (16);
