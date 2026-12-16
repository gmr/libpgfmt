CREATE TABLE t ( -- header
  -- the name
  name text, -- trailing
  -- the key
  id int PRIMARY KEY
  -- old_column int
);

SELECT a,
  -- the b
  b -- trailing
-- source
FROM t
-- filter
WHERE a = 1
  -- and more
  AND b = 2;
