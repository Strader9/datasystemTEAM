SAVEPOINT start_rank;
SELECT SOLVE_REJOIN_RANK(t.team,p.v,'A',2,p.lo,p.hi) FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0);
SELECT PROJECT_REJOIN_RANK(t.team,p.v,'A',2,p.lo,p.hi) FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0);
SELECT TRACE_REJOIN_RANK(t.team,p.v,'A',2,p.lo,p.hi) FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0);
UPDATE points SET v=7 WHERE id=1 AND v=4;
ASSERT (SELECT SUM(p.v) FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0) WHERE t.team='A')=7;
ASSERT (SELECT COUNT(*) FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0) WHERE p.v>7)=1;
ROLLBACK TO start_rank;
ASSERT (SELECT v FROM points WHERE id=1)=4;
