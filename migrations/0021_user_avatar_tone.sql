-- Operator avatar color (index into the .av-N palette in app.css). Stored,
-- not derived from the id: a tone is picked least-used-first among the
-- coworkers the new user will be listed with, so the operators of one
-- register never share a color; and it stays stable once assigned.
ALTER TABLE users ADD COLUMN avatar_tone smallint NOT NULL DEFAULT 0;

-- Backfill: number users contiguously per brand, floaters (no home office)
-- and global admins first, so each office's roster spans distinct tones.
UPDATE users u
SET avatar_tone = (x.rn - 1) % 10
FROM (
    SELECT id, row_number() OVER (ORDER BY brand_id NULLS FIRST, office_id NULLS FIRST, id) AS rn
    FROM users
) x
WHERE x.id = u.id;
