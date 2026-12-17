BEGIN;
CREATE TABLE buyers (region INT, id INT);
CREATE TABLE offers (region INT, id INT);
CREATE TABLE picked (id INT);
INSERT INTO buyers VALUES
    (1,1),(1,2),(1,3),(1,4),(1,5),(1,6),(1,7),(1,8),
    (1,9),(1,10),(1,11),(1,12),(1,13),(1,14),(1,15),(1,16),
    (1,17),(1,18),(1,19),(1,20),(1,21),(1,22),(1,23),(1,24),
    (1,25),(1,26),(1,27),(1,28),(1,29),(1,30),(1,31),(1,32),
    (1,33),(1,34),(1,35),(1,36),(1,37),(1,38),(1,39),(1,40);
INSERT INTO offers VALUES
    (1,1),(1,2),(1,3),(1,4),(1,5),(1,6),(1,7),(1,8),
    (1,9),(1,10),(1,11),(1,12),(1,13),(1,14),(1,15),(1,16),
    (1,17),(1,18),(1,19),(1,20),(1,21),(1,22),(1,23),(1,24),
    (1,25),(1,26),(1,27),(1,28),(1,29),(1,30),(1,31),(1,32),
    (1,33),(1,34),(1,35),(1,36),(1,37),(1,38),(1,39),(1,40);
INSERT INTO picked VALUES (3);
ANALYZE TABLE buyers;
ANALYZE TABLE offers;
ANALYZE TABLE picked;
COMMIT;

EXPLAIN ANALYZE
SELECT b.id, o.id, p.id
FROM buyers b
JOIN offers o ON b.region = o.region
JOIN picked p ON o.id = p.id
ORDER BY b.id;

SELECT COUNT(*) AS matches
FROM buyers b
JOIN offers o ON b.region = o.region
JOIN picked p ON o.id = p.id;
