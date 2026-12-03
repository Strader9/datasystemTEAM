# datasystemTEAM

Rust 编写的磁盘型关系数据库课程原型。SQL 词法和语法分析由 [sqlparser-rs](https://github.com/apache/datafusion-sqlparser-rs) 完成。表目录、磁盘页读写和查询执行由本项目实现。

## 运行

```powershell
cargo build --locked
cargo run --locked -- data demo.sql
```

第一个参数是数据目录，第二个参数是 UTF-8 SQL 文件。省略第二个参数时从标准输入读取 SQL，适合通过 PowerShell 管道执行。首次运行演示时使用空的数据目录。

```powershell
'SELECT COUNT(*) FROM orders;' | cargo run --locked -- data
```

## 当前范围

- 支持 `CREATE TABLE`、位置参数形式的多行 `INSERT INTO ... VALUES`、`SELECT`、单表 `UPDATE` 和 `DELETE`。列类型支持整数和文本。
- 存储由持久化表目录和每表的数据页文件组成。每页 4096 字节，页头记录已使用边界，页内记录带长度前缀，行负载以 JSON 编码。插入以批次写入新的不可变页段，查询按逻辑页号访问。更新和删除用行位置标记旧记录失效，更新再追加新记录。
- 查询支持顺序扫描、条件过滤、投影、哈希等值内连接、逐组累计的 `GROUP BY`、`COUNT(*)` 和整数 `SUM`。
- 多个客户端可同时访问同一数据库目录。扫描、过滤、连接和投影结果逐行传递，命令行将查询结果缓冲后写至标准输出。高基数分组聚合可以将部分状态落盘。查询中途出错时可能已经输出部分结果，请检查进程退出码。支持单语句自动提交和显式多语句事务。

## 索引与执行计划对照

```powershell
.\demo-index.ps1
```

脚本创建一个独立的临时演示数据库。它加载 10,002 行数据并创建索引，然后在独立的进程里执行同一条范围查询，校验两种计划返回的结果和总页读取数。接着插入、更新和删除记录，验证索引仍然可用且与全表扫描一致。

手动执行时，在写入数据后用 `CREATE INDEX orders_id ON orders (id)` 构建单列整数 B+ 树。文件按列保存，重复执行语句会重建该列的索引。受支持的查询会根据整数等值或范围条件自动选择索引。对同一条 SQL 使用 `--no-index` 可强制进行顺序扫描。

```powershell
'EXPLAIN ANALYZE SELECT COUNT(*) FROM orders WHERE id >= 5000 AND id < 5003;' | cargo run --locked -- data
'EXPLAIN ANALYZE SELECT COUNT(*) FROM orders WHERE id >= 5000 AND id < 5003;' | cargo run --locked -- --no-index data
```

`EXPLAIN ANALYZE` 执行查询并输出算子树及实际行数。数据页与选中索引的页读取次数分别统计。新索引的叶节点记录键及对应的页号和行偏移。读页后只解码索引定位的行，再由 Filter 检查完整条件。含 JOIN 的查询从磁盘顺序读取输入，并按构建侧大小选择内存或磁盘分区哈希连接。分组聚合保存每组的计数与求和状态。插入只为新增页生成增量 B+ 树。更新只为新记录创建增量索引，删除写入失效标记。索引扫描及覆盖扫描都会检查标记。索引重建失败时，程序提示警告，查询会避开失效索引。重试写入或重新执行 `CREATE INDEX` 可刷新索引。

## 更新与删除

```sql
UPDATE orders SET amount = 90 WHERE customer_id = 1;
DELETE FROM orders WHERE amount < 10;
```

`SET` 支持整数、文本常量或同表列引用，同一行的多个赋值都基于更新前的值。两条语句都返回受影响的行数。可使用索引的 WHERE 条件会先定位候选记录。旧行和失效标记当前保留在磁盘上，重新执行 CREATE INDEX 可清除索引中的旧条目，数据页空间可用 OPTIMIZE TABLE 回收。省略 `WHERE` 时作用于整张表。

## 大数据量连接

当右表数据页总字节数超过 `DATASYSTEM_JOIN_BUDGET_BYTES` 时，哈希连接将两侧输入分写到临时目录，按分区构建哈希表并探测。较大的构建分区按序列化字节数分块处理，因此重复键聚集到同一分区时仍能继续。该参数默认 64 MiB，用于决定落盘并控制分块大小。实际内存也受解码记录、哈希表、聚合状态和结果集大小影响。

将预算临时设为 1 字节，可强制演示 SQL 的连接进入磁盘分区路径。

```powershell
$env:DATASYSTEM_JOIN_BUDGET_BYTES = '1'
'EXPLAIN ANALYZE SELECT COUNT(*) FROM customers c JOIN orders o ON c.id = o.customer_id;' | cargo run --locked -- data
Remove-Item Env:DATASYSTEM_JOIN_BUDGET_BYTES
```

`Partitioned Hash Join` 的 `spill_bytes` 是两侧分区文件写入的总字节数。分区目录在查询结束时自动清理。

## 高基数分组聚合

`DATASYSTEM_GROUP_MAX_ACTIVE` 默认是 100,000，限制同时在内存中累计的分组数。超过限制时，当前分组写成有序临时文件。归并时按分组键合并计数和求和状态，再逐组输出。这个参数限制的是分组数量，实际内存还取决于分组键和聚合表达式的大小。

用基础演示数据可以强制验证落盘路径。

```powershell
$env:DATASYSTEM_GROUP_MAX_ACTIVE = '1'
'EXPLAIN ANALYZE SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id;' | cargo run --locked -- data
Remove-Item Env:DATASYSTEM_GROUP_MAX_ACTIVE
```

`External Group Aggregate` 的 `spill_bytes` 表示累积写入临时文件的字节数，包括归并重写的数据。查询结束时自动清理临时文件。

## 排行榜与行数限制

```sql
SELECT customer_id, SUM(amount) AS total
FROM orders
GROUP BY customer_id
ORDER BY total DESC, customer_id ASC
LIMIT 10;
```

`ORDER BY ... LIMIT N` 使用最多保留 N 条候选记录的堆。排序键可引用输出别名、从 1 开始的列序号或 SELECT 列表中的表达式。支持多个排序键、`ASC`、`DESC`、`NULLS FIRST` 和 `NULLS LAST`。未指定空值顺序时，升序将空值放在末尾，降序放在开头。无 LIMIT 的 ORDER BY 暂不支持。

`EXPLAIN ANALYZE` 显示 `Top N` 的输入和输出行数。单独使用 `LIMIT` 时，结果只输出指定行数，底层执行仍会读完输入。

## 按索引查找分散记录

对已建索引的整数列，直接用 `IN` 给出待查的键。

```sql
SELECT * FROM orders WHERE id IN (9000, 3, 5001);
```

系统对重复键去重，通过 B+ 树定位候选数据页，并在本次查询内只读取每个候选数据页一次。再用完整的 WHERE 条件筛选记录。可同时用 AND 追加范围条件。执行计划中的 `index_probes` 显示索引探测次数。

同一批键会共享 B+ 树遍历路径。查询使用的索引页数加上候选数据页数达到全表数据页数时，执行器在读取候选数据页之前改走顺序扫描。新建或重建的索引保存键的最小值和最大值，覆盖整个键域的范围条件只需读取索引头即可选择顺序扫描。旧索引可继续按页查询。重新执行 CREATE INDEX 后可启用行级定位。执行计划会显示回退和已读取的索引页数。

`EXPLAIN ANALYZE` 中的 `decoded_rows` 是扫描算子实际解码的行数。多个命中位于同一页时只读取一次该页，同时独立解码每条命中记录。

## 覆盖索引查询

查询的过滤、投影和聚合只需要同一个索引键时，行级 B+ 树可以直接提供匹配记录。查询有其他列依赖时，系统按行偏移读取对应的数据页。

```sql
EXPLAIN ANALYZE
SELECT id, COUNT(*) FROM orders
WHERE id IN (9000, 3, 5001)
GROUP BY id;
```

`Index Only Scan` 显示 `data_pages=0` 和 `decoded_rows=0`。当前在含索引条件的单表查询中选择该路径，仍按页数判断是否改走顺序扫描。旧的页级索引重建后可使用覆盖扫描。

## Windows SQL 工作台

先构建引擎，再双击仓库中的 `launch-workbench.cmd`。启动器会查找 PowerShell 7，包括本机 Codex 的运行环境。

```powershell
cargo build --release --locked
.\launch-workbench.cmd
```

点击“开始演示”会在独立临时目录创建 10,000 行数据和索引，显示示例查询结果，并自动生成执行计划对照。也可以选择已有数据库目录。在编辑器中每次运行一条 SQL，按 Ctrl+Enter 可执行。结果表最多预览前 500 行。对 SELECT 点击“对照执行计划”，会并排显示自动索引和强制全表扫描的统计。

## Nexus 风格工作台

```powershell
cargo build --release --locked
.\launch-nexus.cmd
```

启动器会查找 Node.js，并在浏览器打开本机工作台。点击“运行示例”查看查询结果与读页对照，也可以输入自己的数据库目录和 SQL。窗口中的结果表最多展示前 500 行。关闭启动器窗口或按 Ctrl+C 可停止本地服务。原生工作台仍可通过 `launch-workbench.cmd` 打开。

## 并发访问

同一个数据目录支持多个读者和多个写入请求。写入进程使用数据库文件锁串行执行。只读语句在短暂的发布锁下取得文件快照。写者准备新版本期间，读者可继续访问已发布版本。快照包含同一版本的表、目录和索引。浏览器工作台允许不同客户端并行请求，其两种执行计划始终在同一快照上对照。

快照优先使用硬链接。写入在独立目录中准备新版本。追加仅创建新页段和增量索引，历史文件优先通过硬链接共享。多个写事务串行执行，读事务可与写事务重叠。

## 事务与进程中断恢复

```sql
BEGIN;
UPDATE orders SET amount = 90 WHERE customer_id = 1;
DELETE FROM orders WHERE amount < 10;
COMMIT;
```

同一事务中的语句读取自己的修改。显式事务可以用 ROLLBACK 放弃，SQL 执行出错或批次结束时仍未提交也会放弃。命令行可传入整段 SQL，浏览器工作台可直接运行以 BEGIN 开始的批次。未开启显式事务时，每条写语句独立提交。

提交通过原子替换版本指针发布整套表和索引。进程在发布前退出时，重启后继续使用上一个已提交版本，遗留版本由后续写入清理。目前已验证进程强制退出这一场景，尚未做物理断电耐久、逐页日志恢复或多写者同时提交。

追加产生的索引段会和主索引一起查询。条件覆盖太多页时仍可回退到全表扫描。重复执行 CREATE INDEX 可将增量索引合并回主索引。当前还没有后台合并，长期逐条提交会增加文件数量和索引探测开销，批量 INSERT 可减少段数。

## 压缩与空间回收

```sql
OPTIMIZE TABLE orders;
```

命令将存活记录逐页打包，移除失效标记和旧数据段，并以新行位置重建索引。输出包含存活行数、压缩前后数据页数和回收页数。支持自动提交，也可放在显式事务中一起提交或回滚。

压缩期间需要临时空间存放新版数据和索引。已有读者继续读取旧快照，旧文件在最后一个引用解除后释放。自动后台压缩暂未实现。该命令回收已发布数据库版本中的数据页。保留在数据根目录里的旧格式迁移源文件独立于当前版本。
