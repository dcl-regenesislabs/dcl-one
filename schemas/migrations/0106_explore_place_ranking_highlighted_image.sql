-- Admit an operator's highlight image among the raw keys a place_ranking overlay decides.
ALTER TABLE IF EXISTS explore.place_ranking DROP CONSTRAINT IF EXISTS place_ranking_known_keys;
ALTER TABLE IF EXISTS explore.place_ranking ADD CONSTRAINT place_ranking_known_keys CHECK (overlay <> '{}'::jsonb AND (overlay - 'ranking' - 'exclude_from_ranking' - 'highlighted_image') = '{}'::jsonb);
