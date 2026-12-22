CREATE TABLE points(id INT PRIMARY KEY,tenant INT,v INT,lo INT,hi INT);
CREATE TABLE bands(id INT PRIMARY KEY,tenant INT,mark INT,team_id INT);
CREATE TABLE teams(id INT PRIMARY KEY,team TEXT,enabled INT);
INSERT INTO points VALUES(1,1,4,-1,3000000000),(2,2,6,6,6),(3,3,9,9,9);
INSERT INTO bands VALUES(1,1,4,1),(2,1,7,1),(3,1,9,1),(4,1,-1,1),(5,2,6,2),(6,3,9,3),(7,1,6,4),(8,2,7,3);
INSERT INTO teams VALUES(1,'A',1),(2,'B',1),(3,'C',1),(4,'D',0);
