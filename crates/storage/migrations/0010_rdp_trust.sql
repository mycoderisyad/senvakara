-- Senvakara schema v10: embedded Remote Desktop proof of concept (ADR-041,
-- DESK-IMPL-01). mstsc.exe (ADR-026) stays the default; these columns are used
-- only by the embedded client in its helper process.
--
-- `cert_fingerprint` pins the server's leaf certificate the user accepted
-- (`SHA256:AB:CD:...`, trust on first use like an SSH host key) and
-- `cert_security` how the host was secured when it was accepted, so a later
-- TLS-only answer from a host trusted with NLA is refused as a downgrade.
-- `password_ref` is the opaque name of a Senvakara-owned entry in the OS
-- credential store, never the password itself (ADR-009).
ALTER TABLE rdp_settings ADD COLUMN cert_fingerprint TEXT;
ALTER TABLE rdp_settings ADD COLUMN cert_security TEXT
    CHECK(cert_security IN ('nla','tls'));
ALTER TABLE rdp_settings ADD COLUMN password_ref TEXT;
