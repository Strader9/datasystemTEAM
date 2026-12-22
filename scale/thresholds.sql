CREATE TABLE ledger(id INT PRIMARY KEY,v INT,lo INT,hi INT);
CREATE TABLE rules(id INT PRIMARY KEY,entry_id INT,team TEXT,threshold INT);
INSERT INTO ledger VALUES(1,8,0,14),(2,11,0,11);
INSERT INTO rules VALUES(1,1,'A',0),(2,2,'A',0),(3,1,'B',10),(4,2,'B',10),(5,1,'B',13),(6,2,'C',9);
