-- Safe, additive D1 migration adding icon_name and accent_hex to categories.
-- Does not drop or alter existing rows.
ALTER TABLE categories ADD COLUMN icon_name TEXT NOT NULL DEFAULT 'view-grid-symbolic';
ALTER TABLE categories ADD COLUMN accent_hex TEXT NOT NULL DEFAULT '#7C5CFF';
