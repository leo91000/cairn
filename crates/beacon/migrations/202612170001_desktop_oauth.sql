-- Desktop uses the browser handover for both providers. Android continues
-- to use Credential Manager for Google.
ALTER TABLE native_oauth_handovers
    DROP CONSTRAINT native_oauth_handovers_provider_check,
    ADD CONSTRAINT native_oauth_handovers_provider_check CHECK (provider IN ('github', 'google'));
