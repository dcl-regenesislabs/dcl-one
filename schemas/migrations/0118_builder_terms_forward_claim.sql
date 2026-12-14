-- The object pass creates the table on installations predating Builder terms.
ALTER TABLE IF EXISTS builder.terms_acceptances ADD COLUMN IF NOT EXISTS forward_claim uuid;
