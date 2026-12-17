CREATE TABLE sales_demo (id INT PRIMARY KEY, region TEXT, amount INT);
INSERT INTO sales_demo VALUES
    (1,'A',30),(2,'A',40),(3,'A',40),(4,'B',30),(5,'C',20);

SELECT STABILITY(region, amount) FROM sales_demo;
SELECT STABILITY(region, amount) FROM sales_demo WHERE id <> 3;
EXPLAIN ANALYZE SELECT STABILITY(region, amount) FROM sales_demo;

SELECT RANK_TARGETS(region, amount, 30) FROM sales_demo;
SELECT WHAT_IF(region, amount, 'B', 81) FROM sales_demo;
SELECT WHAT_IF(region, amount, 'A', -80, 'C', 10) FROM sales_demo;
SELECT WHAT_IF_EACH(region, amount, amount * 9 / 10) FROM sales_demo;
SELECT STABILITY_PATH(region, amount) FROM sales_demo;
