ALTER TABLE installation_claim_codes
    ADD COLUMN IF NOT EXISTS analytics_opt_out boolean NOT NULL DEFAULT false;

ALTER TABLE installation_device_claims
    ADD COLUMN IF NOT EXISTS analytics_opt_out boolean NOT NULL DEFAULT false;
