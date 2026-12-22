CREATE TABLE bills(id INT PRIMARY KEY, team TEXT, amount INT);
CREATE TABLE policies(id INT PRIMARY KEY, team TEXT, lo INT, hi INT);
INSERT INTO bills VALUES (1,'A',5),(2,'A',5),(3,'A',-2);
INSERT INTO policies VALUES (10,'A',-10,12),(20,'A',-3,8);
SELECT TRACE_SUM_ONCE(b.team,b.amount,'A') FROM bills b JOIN policies p ON b.team=p.team;
SELECT SUM_BOUNDS_ONCE(b.team,b.amount,'A',p.lo,p.hi) FROM bills b JOIN policies p ON b.team=p.team;
SELECT SOLVE_SUM_ONCE(b.team,b.amount,'A',20,p.lo,p.hi) FROM bills b JOIN policies p ON b.team=p.team;
