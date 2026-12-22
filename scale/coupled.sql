CREATE TABLE invoices(id INT PRIMARY KEY,team TEXT,code INT,amount INT);
CREATE TABLE credits(id INT PRIMARY KEY,code INT,amount INT);
INSERT INTO invoices VALUES(1,'A',1,4);
INSERT INTO credits VALUES(1,5,2);
