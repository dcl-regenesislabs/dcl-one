ALTER TABLE IF EXISTS credits.wallets ADD COLUMN IF NOT EXISTS enrolled_at timestamp without time zone;
ALTER TABLE IF EXISTS credits.purchases ADD COLUMN IF NOT EXISTS paid_at timestamp without time zone;
ALTER TABLE IF EXISTS credits.purchases ADD COLUMN IF NOT EXISTS card_provider_params text;
ALTER TABLE IF EXISTS credits.purchases ADD COLUMN IF NOT EXISTS card_provider_attempts integer;
