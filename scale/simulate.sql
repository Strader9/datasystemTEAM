-- Run with --simulate after loading scale/stability.sql into a fresh demo database.
SAVEPOINT original;
SELECT TRACE_SUM(region, amount, 'A') FROM sales_demo;
SELECT SOLVE_SUM(region, amount, 'A', 85, 15) FROM sales_demo;
SELECT SOLVE_LEAD(region, amount, 'B', 90) FROM sales_demo;
UPDATE sales_demo SET amount = 111 WHERE id = 4 AND region = 'B' AND amount = 30;
SELECT RANK_TARGETS(region, amount) FROM sales_demo;
ROLLBACK TO original;
SELECT RANK_TARGETS(region, amount) FROM sales_demo;
