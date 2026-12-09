-- Encrypted secret store (ADR 0009). Only ciphertext lives here; the key stays outside the
-- database and outside every backup. TOTP secrets move here from account.totp_secret/totp_pending
-- (the store moves existing values at startup, then clears the old columns).
CREATE TABLE secret (
    name        TEXT PRIMARY KEY,
    nonce       BLOB NOT NULL,
    ciphertext  BLOB NOT NULL,
    key_version INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;
