-- Safe, additive D1 migration adding explicit collection metadata ("curated" | "community").
-- Does not drop or alter existing rows. Existing records default to 'curated'.
ALTER TABLE wallpapers ADD COLUMN collection TEXT NOT NULL DEFAULT 'curated';
CREATE INDEX IF NOT EXISTS idx_wallpapers_collection ON wallpapers(collection);
