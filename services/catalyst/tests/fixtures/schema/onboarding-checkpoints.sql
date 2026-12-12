-- The checkpoint relation in an existing database before feature removal.
CREATE TABLE explore_api.onboarding_checkpoints (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    user_id text NOT NULL CHECK (char_length(user_id) BETWEEN 1 AND 255),
    checkpoint smallint NOT NULL CHECK (checkpoint BETWEEN 1 AND 7),
    email text CHECK (char_length(email) <= 255),
    wallet text CHECK (char_length(wallet) <= 255 AND wallet = lower(wallet)),
    reached_at timestamp with time zone NOT NULL,
    completed_at timestamp with time zone,
    metadata jsonb CHECK (jsonb_typeof(metadata) = 'object'),
    CONSTRAINT onboarding_checkpoints_user_checkpoint_key UNIQUE (user_id, checkpoint)
);

-- A wallet-identified checkpoint resolves to the lowest checkpoint (then the
-- oldest row) bound to that wallet with an email.
CREATE INDEX onboarding_checkpoints_wallet_idx
    ON explore_api.onboarding_checkpoints (wallet, checkpoint, id)
    WHERE wallet IS NOT NULL AND email IS NOT NULL;

-- The nudge candidates: open rows with an email, by age.
CREATE INDEX onboarding_checkpoints_pending_idx
    ON explore_api.onboarding_checkpoints (reached_at)
    WHERE email IS NOT NULL AND completed_at IS NULL;
