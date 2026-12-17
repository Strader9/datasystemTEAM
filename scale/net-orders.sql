CREATE TABLE regions(id INT PRIMARY KEY, label TEXT);
CREATE TABLE orders(id INT PRIMARY KEY, region_id INT REFERENCES regions(id));
CREATE TABLE items(id INT PRIMARY KEY, order_id INT REFERENCES orders(id), amount INT, floor_v INT, ceiling_v INT, budget INT);
INSERT INTO regions VALUES(1,'East'),(2,'West'),(3,'North');
INSERT INTO orders VALUES(10,1),(11,1),(20,2),(30,3);
INSERT INTO items VALUES(1,10,8,5,10,2),(2,11,-15,-20,-3,4),(3,10,2,2,2,0),(4,20,1,0,4,1),(5,30,-9,-10,3,2);
CREATE INDEX ix_items_order ON items(order_id);
