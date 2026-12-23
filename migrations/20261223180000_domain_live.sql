-- Whether the proxy in front of the service answers for the domain: it is pointed here
-- and has a certificate. Being verified only says whose it is.
ALTER TABLE domains ADD COLUMN live BOOLEAN NOT NULL DEFAULT FALSE;
