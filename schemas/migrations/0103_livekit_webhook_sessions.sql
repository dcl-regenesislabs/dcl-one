-- New durable webhook tables are installed by the current-state object pass.
-- Voice row stamps distinguish replacement membership from delayed completion.
ALTER TABLE IF EXISTS social.community_voice_chat_users
    ADD COLUMN IF NOT EXISTS webhook_version uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE IF EXISTS social.private_voice_chat_participants
    ADD COLUMN IF NOT EXISTS webhook_version uuid NOT NULL DEFAULT gen_random_uuid();
