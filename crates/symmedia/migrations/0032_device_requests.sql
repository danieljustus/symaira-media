-- Device login by QR (M5 phase 1, RFC 8628 shaped). A device without a keyboard (Apple TV) asks
-- for a login, shows a short code, and polls with a secret until a person approves in the web.
-- Code and secret are stored only as hashes; the device token is made when the device collects
-- it, so it never rests in the database. Expired rows go away when the next request is made.
CREATE TABLE device_request (
    id          INTEGER PRIMARY KEY,
    code_hash   TEXT NOT NULL UNIQUE,
    secret_hash TEXT NOT NULL,
    device_name TEXT NOT NULL,
    platform    TEXT NOT NULL CHECK (platform IN ('macos', 'ios', 'ipados', 'tvos')),
    state       TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'approved', 'denied')),
    account_id  INTEGER REFERENCES account (id) ON DELETE CASCADE,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL
) STRICT;
