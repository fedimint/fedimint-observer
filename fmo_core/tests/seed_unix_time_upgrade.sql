INSERT INTO federations VALUES ('\x07', '\x00'), ('\x08', '\x00');
INSERT INTO sessions VALUES ('\x07', 0, '\x00'), ('\x08', 0, '\x00');
INSERT INTO unix_time_votes VALUES
    ('\x07', 0, 0, 0, 1704067200),
    ('\x07', 0, 1, 1, 1704067260),
    ('\x07', 0, 2, 0, 253402300799),
    ('\x08', 0, 0, 0, 1704067200),
    ('\x08', 0, 1, 1, 1704067260),
    ('\x08', 0, 2, 2, 1704067320);
SELECT record_new_session('\x07', 0);
SELECT record_new_session('\x08', 0);

-- A legacy estimate with no supported source must not date the first new session.
INSERT INTO federations VALUES ('\x09', '\x00');
INSERT INTO sessions VALUES ('\x09', 0, '\x00');
SELECT record_new_session('\x09', 0);
UPDATE session_times SET estimated_session_timestamp = '1970-01-01' WHERE federation_id = '\x09';

-- Block-only federation: both sessions count on the first block's legacy day
-- until the second block arrives. No Unix-clock migration repair is scheduled.
INSERT INTO federations VALUES ('\x0b', '\x00');
INSERT INTO sessions VALUES ('\x0b', 0, '\x00'), ('\x0b', 1, '\x00');
INSERT INTO transactions VALUES ('\xb0', '\x0b', 0, 0, '\x00'), ('\xb1', '\x0b', 1, 0, '\x00');
INSERT INTO block_times VALUES (22003, '2999-01-01');
INSERT INTO block_height_votes VALUES ('\x0b', 0, 0, 0, 22003), ('\x0b', 1, 0, 0, 22004);
SELECT record_new_session('\x0b', 0);
SELECT record_new_session('\x0b', 1);
