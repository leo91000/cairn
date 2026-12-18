-- A null reference is a permanent reservation, including after account deletion.
-- An installation can own several names. Only installations.slug serves the app.
LOCK TABLE installations IN SHARE ROW EXCLUSIVE MODE;

CREATE TABLE installation_slugs (
    slug text PRIMARY KEY,
    installation_id text REFERENCES installations(id) ON DELETE SET NULL
        DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX installation_slugs_installation ON installation_slugs (installation_id)
    WHERE installation_id IS NOT NULL;

INSERT INTO installation_slugs (slug, installation_id)
SELECT slug, CASE WHEN owner_id IS NOT NULL THEN id END FROM installations;

-- Reserve generated and chosen names in the same unique index. A BEFORE trigger
-- can retry generation before inserting the installation (hence the deferred FK).
CREATE FUNCTION reserve_installation_slug() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF OLD.owner_id IS DISTINCT FROM NEW.owner_id THEN
            UPDATE installation_slugs SET installation_id = NULL WHERE installation_id = OLD.id;
            IF NEW.owner_id IS NULL THEN
                RETURN NEW;
            END IF;
            -- Recovery begins a new ownership period, even for the same account.
            NEW.slug := cairn_readable_slug();
        ELSIF NEW.slug = OLD.slug THEN
            RETURN NEW;
        ELSE
            -- Forgotten installations left no record before this migration.
            -- Never allow a manual claim in the historical generator namespace.
            IF NEW.slug ~ '^[a-z]+-[a-z]+-[0-9a-f]{8}$' AND NOT EXISTS (
                SELECT 1 FROM installation_slugs WHERE slug = NEW.slug AND installation_id = NEW.id
            ) THEN
                RAISE unique_violation USING CONSTRAINT = 'installation_slugs_pkey';
            END IF;

            -- Only this installation may return to one of its redirects.
            INSERT INTO installation_slugs AS names (slug, installation_id)
            VALUES (NEW.slug, NEW.id)
            ON CONFLICT (slug) DO UPDATE SET installation_id = NEW.id
                WHERE names.installation_id = NEW.id;
            IF NOT FOUND THEN
                RAISE unique_violation USING CONSTRAINT = 'installation_slugs_pkey';
            END IF;
            RETURN NEW;
        END IF;
    END IF;

    LOOP
        INSERT INTO installation_slugs (slug, installation_id)
        VALUES (NEW.slug, CASE WHEN NEW.owner_id IS NOT NULL THEN NEW.id END)
        ON CONFLICT DO NOTHING;
        EXIT WHEN FOUND;
        NEW.slug := cairn_readable_slug();
    END LOOP;
    RETURN NEW;
END;
$$;

CREATE TRIGGER reserve_installation_slug
BEFORE INSERT OR UPDATE OF slug, owner_id ON installations
FOR EACH ROW EXECUTE FUNCTION reserve_installation_slug();
