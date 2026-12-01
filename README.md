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

- 支持 `CREATE TABLE`、位置参数形式的多行 `INSERT INTO ... VALUES`、`SELECT`。列类型支持整数和文本。
- 存储由持久化表目录和每表的数据页文件组成。每页 4096 字节，页头记录已使用边界，页内记录带长度前缀，行负载以 JSON 编码。写入以批次追加新页。
- 查询支持顺序扫描、条件过滤、投影、内连接等值匹配、`GROUP BY`、`COUNT(*)` 和整数 `SUM`。
- 当前面向单进程运行，查询中间结果驻留内存。事务和崩溃恢复待实现。

## 索引与执行计划对照

```powershell
.\demo-index.ps1
```

脚本创建一个独立的临时演示数据库。它加载 10,002 行数据并创建索引，然后在独立的进程里执行同一条范围查询，校验两种计划返回的结果和总页读取数。

手动执行时，在写入数据后用 `CREATE INDEX orders_id ON orders (id)` 构建单列整数 B+ 树。文件按列保存，重复执行语句会重建该列的索引。受支持的查询会根据整数等值或范围条件自动选择索引。对同一条 SQL 使用 `--no-index` 可强制进行顺序扫描。

```powershell
'EXPLAIN ANALYZE SELECT COUNT(*) FROM orders WHERE id >= 5000 AND id < 5003;' | cargo run --locked -- data
'EXPLAIN ANALYZE SELECT COUNT(*) FROM orders WHERE id >= 5000 AND id < 5003;' | cargo run --locked -- --no-index data
```

`EXPLAIN ANALYZE` 执行查询并输出算子树及实际行数。数据页与选中索引的页读取次数分别统计。叶节点记录键与候选数据页，读页后由 Filter 重新检查原始条件。含 JOIN 的查询暂用顺序扫描。新增数据会使旧索引失效，查询自动回退到顺序扫描，直到重新运行 `CREATE INDEX`。
