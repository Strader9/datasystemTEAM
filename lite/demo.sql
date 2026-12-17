CREATE TABLE customers (id INT, name TEXT);
CREATE TABLE orders (id INT, customer INT, amount INT);
INSERT INTO customers VALUES (1,'Alice'),(2,'Bob'),(3,'Chen');
INSERT INTO orders VALUES (103,1,20),(404,2,9);
INSERT INTO orders VALUES (519,1,30),(812,3,8);
INSERT INTO orders VALUES (2407,2,40),(3091,2,5);
SELECT id, amount FROM orders WHERE id IN (103,2407);
SELECT c.name, COUNT(*) AS orders, SUM(o.amount) AS total
FROM customers c JOIN orders o ON c.id = o.customer
WHERE o.amount >= 10 GROUP BY c.name;
