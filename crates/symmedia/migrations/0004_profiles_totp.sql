-- Second factor (D50). shortcut: secret stored hex-encoded in the database; move into the encrypted secret store (ADR 0009) in phase 9.
ALTER TABLE account ADD COLUMN totp_secret TEXT;
ALTER TABLE account ADD COLUMN totp_pending TEXT;
ALTER TABLE account ADD COLUMN totp_last_step INTEGER;
