INSERT INTO federations VALUES ('\xaa', '\x00'), ('\xbb', '\x00');
INSERT INTO sessions (federation_id, session_index, session)
SELECT '\xaa', idx, '\x00' FROM generate_series(0, 3) idx;
INSERT INTO sessions (federation_id, session_index, session) VALUES ('\xbb', 0, '\x00');
INSERT INTO block_times VALUES
    (701001, '2024-06-01'), (701002, '2024-06-02'),
    (701003, '2024-06-03'), (701004, '2024-07-10');
INSERT INTO block_height_votes VALUES
    ('\xaa', 0, 0, 0, 701001), ('\xaa', 1, 0, 0, 701002),
    ('\xaa', 2, 0, 0, 701003), ('\xaa', 3, 0, 0, 701004),
    ('\xbb', 0, 0, 0, 701004);

INSERT INTO transactions VALUES
    ('\x01', '\xaa', 0, 1, '\x00'), -- Lightning v1 offer
    ('\x02', '\xaa', 0, 2, '\x00'), -- Module known, details still missing
    ('\x03', '\xaa', 1, 1, '\x00'), -- Earliest decoded v1 funding
    ('\x04', '\xaa', 2, 1, '\x00'), -- v1 refund or claim
    ('\x05', '\xaa', 2, 2, '\x00'), -- v2 funding for two outpoints
    ('\x06', '\xaa', 2, 3, '\x00'), -- Mint exchange
    ('\x07', '\xaa', 3, 1, '\x00'), -- v1 repeated funding
    ('\x08', '\xaa', 3, 2, '\x00'), -- v2 claim
    ('\x09', '\xaa', 3, 3, '\x00'), -- Deposit with undetermined amount
    ('\x0a', '\xaa', 3, 4, '\x00'), -- Wallet v2 withdrawal, with change
    ('\x0b', '\xaa', 3, 5, '\x00'), -- Wallet v1 deposit
    ('\x0c', '\xaa', 3, 6, '\x00'), -- Unknown module
    ('\x0d', '\xbb', 0, 1, '\x00'); -- Same v1 contract ID in another federation
INSERT INTO transaction_inputs (federation_id, txid, in_index, kind, amount_msat) VALUES
    ('\xaa', '\x02', 0, 'mint', 330),
    ('\xaa', '\x03', 0, 'mint', 1100),
    ('\xaa', '\x04', 0, 'ln', 1000),
    ('\xaa', '\x05', 0, 'mintv2', 91000),
    ('\xaa', '\x06', 0, 'mintv2', 200), ('\xaa', '\x06', 1, 'mintv2', 400),
    ('\xaa', '\x07', 0, 'mint', 220),
    ('\xaa', '\x08', 0, 'lnv2', 50000),
    ('\xaa', '\x09', 0, 'walletv2', NULL), ('\xaa', '\x09', 1, 'mintv2', 100),
    ('\xaa', '\x0a', 0, 'mintv2', 1000),
    ('\xaa', '\x0b', 0, 'wallet', 2000), ('\xaa', '\x0b', 1, 'mint', 500),
    ('\xbb', '\x0d', 0, 'mint', 220);
INSERT INTO transaction_outputs (federation_id, txid, out_index, kind, ln_contract_interaction_kind, ln_contract_id, amount_msat) VALUES
    ('\xaa', '\x01', 0, 'ln', 'offer', '\xff', 0),
    ('\xaa', '\x02', 0, 'ln', NULL, NULL, NULL),
    ('\xaa', '\x03', 0, 'ln', 'fund', '\xff', 1000), ('\xaa', '\x03', 1, 'mint', NULL, NULL, 80),
    ('\xaa', '\x04', 0, 'mint', NULL, NULL, 990),
    ('\xaa', '\x05', 0, 'lnv2', NULL, NULL, 50000), ('\xaa', '\x05', 1, 'lnv2', NULL, NULL, 40000),
    ('\xaa', '\x06', 0, 'mintv2', NULL, NULL, 270), ('\xaa', '\x06', 1, 'mintv2', NULL, NULL, 300),
    ('\xaa', '\x07', 0, 'ln', 'fund', '\xff', 200),
    ('\xaa', '\x08', 0, 'mintv2', NULL, NULL, 49500),
    ('\xaa', '\x09', 0, 'mintv2', NULL, NULL, 5000),
    ('\xaa', '\x0a', 0, 'walletv2', NULL, NULL, 800), ('\xaa', '\x0a', 1, 'mintv2', NULL, NULL, 190),
    ('\xaa', '\x0b', 0, 'mint', NULL, NULL, 2400),
    ('\xaa', '\x0c', 0, 'unknown_module', NULL, NULL, NULL),
    ('\xbb', '\x0d', 0, 'ln', 'fund', '\xff', 200);

SELECT record_new_session('\xaa', i) FROM generate_series(0, 3) i ORDER BY i;
SELECT record_new_session('\xbb', 0);
