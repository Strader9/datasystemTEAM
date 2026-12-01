CREATE TABLE customers (id INT, name TEXT);
CREATE TABLE orders (customer_id INT, amount INT);
INSERT INTO customers VALUES (1, 'Alice'), (2, 'Bob');
INSERT INTO orders VALUES (1, 20), (1, 30), (2, 5);
SELECT c.name, COUNT(*) AS orders, SUM(o.amount) AS total
FROM customers AS c INNER JOIN orders AS o ON c.id = o.customer_id
WHERE o.amount >= 10
GROUP BY c.name;
