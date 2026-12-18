CREATE TABLE provider_webhook_sources (
    installation_id text NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
    source_id text NOT NULL,
    owner_id text NOT NULL,
    configuration bytea NOT NULL,
    configuration_digest text NOT NULL,
    verified_scopes text[] NOT NULL DEFAULT ARRAY[]::text[],
    PRIMARY KEY (installation_id, source_id)
);

CREATE TABLE provider_webhook_deliveries (
    installation_id text NOT NULL,
    source_id text NOT NULL,
    delivery_id text NOT NULL,
    -- A delivered receipt retains the ID only, so a provider retry is harmless.
    payload bytea,
    ci_hint boolean NOT NULL DEFAULT false,
    receipt_token bigint GENERATED ALWAYS AS IDENTITY,
    accepted_at timestamptz NOT NULL DEFAULT now(),
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (installation_id, source_id, delivery_id),
    FOREIGN KEY (installation_id, source_id)
        REFERENCES provider_webhook_sources(installation_id, source_id) ON DELETE CASCADE
);

CREATE INDEX provider_webhook_deliveries_pending
    ON provider_webhook_deliveries (installation_id, accepted_at, delivery_id)
    WHERE payload IS NOT NULL;
CREATE INDEX provider_webhook_deliveries_retry ON provider_webhook_deliveries (installation_id, source_id, ci_hint, next_attempt_at) WHERE payload IS NOT NULL;
CREATE INDEX provider_webhook_deliveries_expiry ON provider_webhook_deliveries (accepted_at);
