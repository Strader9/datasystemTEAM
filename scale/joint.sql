CREATE TABLE wages(id INT PRIMARY KEY,team TEXT,v INT,lo INT,hi INT);
CREATE TABLE bonuses(id INT PRIMARY KEY,team TEXT,v INT,lo INT,hi INT);
INSERT INTO wages VALUES(1,'A',2,2,5),(2,'B',8,8,8),(3,'A',1,1,1);
INSERT INTO bonuses VALUES(1,'A',1,1,3),(2,'B',1,1,1);
