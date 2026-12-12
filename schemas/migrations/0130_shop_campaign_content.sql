-- A campaign's typed content (campaigns/content.rs): the theme, the label
-- per locale and the accent, beside the banner document it already has. A
-- row written before them takes its tab name (or its name) as the English
-- label. `tab_name` stays, written as `label.en`, for the binaries that
-- still read it. The new tables (`shop.campaign_items`,
-- `shop.campaign_images`) come from the object pass.
ALTER TABLE IF EXISTS shop.campaigns
    ADD COLUMN IF NOT EXISTS theme text,
    ADD COLUMN IF NOT EXISTS label jsonb NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN IF NOT EXISTS accent jsonb;
ALTER TABLE shop.campaigns ADD CONSTRAINT campaigns_theme_slug CHECK (theme IS NULL OR theme ~ '^[a-z][a-z0-9-]{0,31}$');
ALTER TABLE shop.campaigns ADD CONSTRAINT campaigns_label_object CHECK (jsonb_typeof(label) = 'object');
ALTER TABLE shop.campaigns ADD CONSTRAINT campaigns_accent_object CHECK (accent IS NULL OR jsonb_typeof(accent) = 'object');
UPDATE shop.campaigns SET label = jsonb_build_object('en', coalesce(nullif(btrim(tab_name), ''), name)) WHERE label = '{}'::jsonb;
