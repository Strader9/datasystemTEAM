CREATE TABLE entries(id INT PRIMARY KEY, v INT, lo INT, hi INT);
CREATE TABLE memberships(id INT PRIMARY KEY, entry_id INT REFERENCES entries(id), team TEXT);
INSERT INTO entries VALUES(1,10,0,20),(2,2,0,6),(3,5,0,10),(4,9,9,9);
INSERT INTO memberships VALUES(1,1,'A'),(2,1,'B'),(3,2,'A'),(4,3,'B'),(5,4,'C'),(6,1,'A');
