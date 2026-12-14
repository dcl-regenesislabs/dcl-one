-- Preserve outstanding player grants when upgrading an existing reservation table.
ALTER TABLE IF EXISTS social.world_admission_reservations
    ADD COLUMN IF NOT EXISTS grant_id uuid NOT NULL DEFAULT gen_random_uuid(),
    ADD COLUMN IF NOT EXISTS created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    ADD COLUMN IF NOT EXISTS source_key bytea NOT NULL DEFAULT ''::bytea,
    ADD COLUMN IF NOT EXISTS redeemed_at timestamp with time zone;
