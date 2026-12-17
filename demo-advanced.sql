BEGIN;
CREATE TABLE clients (id INT PRIMARY KEY, name TEXT UNIQUE);
CREATE TABLE scores (
    id INT PRIMARY KEY,
    client_id INT REFERENCES clients(id),
    region INT NOT NULL,
    score INT
);
INSERT INTO clients VALUES (1,'Alice'),(2,'Bob'),(3,'Cara'),(4,'Dee');
INSERT INTO scores VALUES (1,1,1,90),(2,2,1,90),(3,3,2,76),(4,1,1,80);
CREATE INDEX ix_region ON scores(region);
CREATE INDEX ix_id ON scores(id);
ANALYZE TABLE scores;
COMMIT;

SELECT id,region,score,
       RANK() OVER (PARTITION BY region ORDER BY score DESC) AS ranking
FROM scores ORDER BY region,ranking,id;

SELECT c.id,c.name,COUNT(s.id) AS orders,MAX(s.score) AS best
FROM clients c LEFT JOIN scores s ON c.id=s.client_id
GROUP BY c.id,c.name ORDER BY c.id;

SELECT name FROM clients WHERE id IN
    (SELECT client_id FROM scores WHERE score >= 90) ORDER BY name;

EXPLAIN ANALYZE SELECT score FROM scores WHERE region=1 AND id=2;

SELECT id, region, score,
       LAG(score) OVER (PARTITION BY region ORDER BY id) AS prev_score,
       SUM(score) OVER (PARTITION BY region ORDER BY id ROWS UNBOUNDED PRECEDING) AS running_total,
       MAX(score) OVER (PARTITION BY region ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) AS recent_best
FROM scores ORDER BY region, id;
