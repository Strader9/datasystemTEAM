# DataSystem TEAM

用 Rust 实现的磁盘型关系数据库原型，带浏览器 SQL 工作台。可运行 SQL、比较索引与全表扫描，并通过执行计划查看实际读页和解码行数。SQL 词法与语法分析由 [sqlparser-rs](https://github.com/apache/datafusion-sqlparser-rs) 提供，表目录、磁盘存储、查询算子、索引和事务由本项目实现。

第一次使用？跟着[浏览器本地版使用指南](docs/browser-guide.md)导入五条运单，体验条件发现、事务、执行计划和离线查询。

## 快速开始

需要 Rust 和 Cargo。Windows 上启动浏览器工作台还需要 Node.js。启动器会在 PATH、常见安装位置和 Codex 本机运行环境中查找 Node.js。

```powershell
git clone https://github.com/Strader9/datasystemTEAM.git
Set-Location datasystemTEAM
cargo build --release --locked
.\launch-nexus.cmd
```

### 浏览器 SQL 工作台

![条件发现工作台中的目标分布、条件与验证结果](docs/discovery.png)

首页 **条件发现** 支持从一组分散的目标记录反推 SQL。点击「运行示例」，工作台会在运单表中查找能选中 103、519、2407 三条记录的条件。三条运单都位于 2 区，但 404 也在该区；同一份快照验证后，系统给出只命中目标的批次条件。可把 SQL 放入编辑器，或在数据变化后点击「复验条件」查看多选、漏选和具体反例。

自有表需要整数标识列和完整的目标 ID 集合（每次 1–256 个，每个目标只对应一行）。引擎按 SQL 条件字符数比较单列等值、值集合、整数闭区间和两个字段的等值组合，并保留按 ID 枚举的候选。返回的是这些候选中经验证最短的条件。字符数衡量表达长度；查询耗时可在执行计划中另行比较。

工作台在本机浏览器打开。初次使用可点右上角 **「运行示例」**，系统会在独立临时目录创建 **10,000 行**演示数据和索引，执行查询并生成两种执行计划。

1. **查询编辑器**可以输入数据库目录和 SQL，点击「运行 SQL」或按 `Ctrl+Enter` 执行。常规查询每次执行一条语句，也支持以 `BEGIN` 开头的事务批次。
2. **查询结果**展示总行数和前 500 行。示例会返回三个分散的索引键。
3. **执行计划**并排展示自动索引和强制全表扫描。两种计划读取同一份快照，可比较数据页、索引页和解码行数，并展开算子树。修改 SQL 后点击「对比执行计划」可重新生成对照。

4. **SQL 终端**可以直接输入 SQL、`.tables` 和 `.help`。回车执行，Shift+Enter 换行。切换工作台视图时会保持终端状态，`BEGIN` 后可分多次输入，再用 `COMMIT` 或 `ROLLBACK` 结束事务。终端连接当前数据库目录，使用「关闭会话」或 `.quit` 可退出并回滚未提交修改。闲置会话约 5 分钟后会自动关闭。

关闭启动器窗口或按 `Ctrl+C` 可以停止本地服务。也可用 [Windows 原生启动入口](launch-workbench.cmd) 打开原生工作台，原生版需要 PowerShell 7。

### 打开与导入本地文件

浏览器工作台支持将本地文件拖入窗口，也可以在「本地文件」页选择文件。顶部的数据库目录决定导入位置。

| 文件 | 支持方式 |
|---|---|
| UTF-8 SQL | 打开到编辑器供检查和修改。点击「运行整份脚本」执行多个语句，遵循脚本本身的事务边界。需要整体回滚的写入请放在同一个 `BEGIN` 和 `COMMIT` 中。 |
| UTF-8 CSV | 首行列名，支持带引号的逗号、双引号和换行。 |
| Excel XLS、XLSX | 选择工作表，首行作为列名。读取工作簿保存的单元格值；公式结果依赖文件中的缓存。 |
| UTF-8 JSON | 输入非空对象数组，每项字段一致，可使用字符串、数字和布尔值。缺失值、null 和嵌套数据会报告错误。 |

预览显示全表推断的类型、总行数和前 8 行。只有整列均为规范的 64 位有符号整数才建为 INT；含前导零、空串、小数或混合值的列建为 TEXT。导入在一次事务中新建表，同名表会报错，任何一批写入失败都会撤销本次建表和数据。成功后可直接查询，含整数列的表也可直接进入条件发现。

浏览器单文件上限为 32 MiB。命令行可直接使用本地路径，文件解析所需内存取决于数据大小。

```powershell
cargo run --release --locked -- --preview-file ".\运单.csv"
cargo run --release --locked -- --import-file ".\data" shipments ".\运单.xlsx" "十二月"
cargo run --release --locked -- --import-file ".\data" events ".\events.json"
```

### 命令行

以下命令使用新数据目录。重复执行建表脚本时请换一个空目录。

```powershell
cargo run --release --locked -- data demo.sql
'SELECT COUNT(*) FROM orders;' | cargo run --release --locked -- data
```

第一个位置参数是数据库目录，第二个是 UTF-8 SQL 文件。省略文件参数时，从标准输入读取 SQL。

## SQL 与存储能力

| 模块 | 已实现 |
|---|---|
| SQL | `CREATE TABLE`、多行 `INSERT INTO ... VALUES`、单表 `UPDATE` 和 `DELETE`。列类型支持整数和文本。 |
| 查询执行 | 顺序扫描、过滤、投影、等值内连接及左/右/全外连接、`DISTINCT`、`LIKE`、`GROUP BY`、`HAVING`、`COUNT(*)`、`COUNT(列)`、整数 `SUM`、`MIN/MAX`、全量排序与分页。连接、聚合和排序可使用临时文件。 |
| 磁盘存储 | 持久化表目录、4 KiB 数据页和不可变页段。插入追加新页。更新标记旧行并追加新行。删除只写入失效标记。 |
| 索引 | 单列整数 B+ 树，支持等值、范围和 `IN`。按页合并读取，按行偏移解码，可覆盖查询直接从索引返回结果。 |
| 事务 | 单语句自动提交、`BEGIN`、`COMMIT`、`ROLLBACK`、并行快照、只读事务、保存点和表级乐观并发控制。 |
| 维护 | `OPTIMIZE TABLE` 重新打包存活记录、清除失效标记，并按新的行位置重建索引。 |

使用有界堆的 `ORDER BY ... LIMIT` 支持多列排序、输出别名和列序号。可用 `LIMIT 20 OFFSET 20` 读取第二页，也可以单独使用 `OFFSET` 跳过若干行。分页作用于过滤、连接和分组后的结果。若需要在数据不变时稳定翻页，请按能唯一确定行顺序的字段排序，例如 `SELECT id FROM samples ORDER BY id LIMIT 20 OFFSET 20;`（假设 id 唯一）。

可以单独使用 `ORDER BY`。小分页保留至多 `OFFSET + LIMIT` 行。完整排序或深分页超过排序行数阈值后使用临时文件归并。普通排序支持未投影的列，`DISTINCT` 要求排序键出现在输出中。去重集合目前保存在内存中。对没有过滤、聚合或排序的单表查询，扫描器读够 `OFFSET + LIMIT` 条存活记录即停止，`LIMIT 0` 跳过数据页。其他分页路径仍消费完整输入。`EXPLAIN ANALYZE` 显示算子实际处理的行数。

### 分组查询示例

在运行过 `demo.sql` 的库中查询订单，按客户汇总并筛选至少有两笔订单的客户。示例中客户 1 的订单数为 2，金额合计为 50。

```sql
SELECT customer_id, COUNT(*) AS n, MIN(amount) AS low,
       MAX(amount) AS high, SUM(amount) AS total
FROM orders
GROUP BY customer_id
HAVING COUNT(*) >= 2
ORDER BY total DESC, customer_id;
```

`SELECT`、过滤条件和 `UPDATE` 右侧支持整数加减乘除和取余。整数除法向零截断，除零与溢出会报错。`LIKE` 支持 `%`、`_` 和单字符 `ESCAPE`。存储列仍限于非空整数和文本，空输入的 `MIN/MAX/SUM` 返回 NULL。支持 WHERE 中的非关联 `IN`、`NOT IN`、`EXISTS`、`NOT EXISTS` 子查询。外连接没有匹配的列使用 NULL，`COUNT(列)` 只计非空值。排名窗口支持 `ROW_NUMBER()`、`RANK()` 和 `DENSE_RANK()`，可按列分区和排序。当前外连接在内存中构建右表，排名窗口缓存过滤后的输入，不支持关联子查询、窗口帧及同层分组与窗口混用。

### 约束、窗口与统计信息

在空库运行 [示例脚本](demo-advanced.sql)。可在浏览器工作台的“本地文件”打开脚本，选择“运行整份脚本”。结果中每个区域各自排名，同为 90 分的两条记录并列第一，客户 4 没有订单，外连接仍保留该行。

- 支持列级和表级 `PRIMARY KEY`、`UNIQUE`、`REFERENCES` 及表级复合键。主表被引用的列必须有匹配的唯一键。按语句校验并在提交合并后复检，当前以扫描及内存键集合为主。重复键返回 `23505`，悬空引用返回 `23503`。不支持级联或延迟校验。主键约束不会自动创建物理索引。
- 用 `ANALYZE TABLE scores;` 收集整数列统计。每列最多保留 2,048 个抽样值。多列各自有可用索引时，按估算命中行数和区间数选择候选，实际访问代价过高时仍可回退到顺序扫描。`EXPLAIN ANALYZE` 的 `candidate_column` 是从 1 起算的列号，`estimated_rows` 是单列估计值。修改数据会使旧统计失效，需要重新分析。这一优化只影响访问路径，不重排连接。

### 查询与写入细节

- 整数索引可处理 `BETWEEN`、`NOT BETWEEN` 和同列的多个 `OR` 条件。区间重叠时先合并，跨字段条件保留完整谓词校验。
- 插入可以显式指定全部列并改变顺序，例如 `INSERT INTO samples(amount,id) VALUES (30,10);`。更新仍报告匹配行数，只有字段值发生变化的行才追加数据和删除标记。
- 落盘连接按需创建分区文件。落盘分组合并最后两个已有归并段时直接输出。读快照异常退出后，下一次无活跃读者的写事务可清理带引擎标记的遗留快照。
- 浏览器结果表通过按行编码的 JSON 传输，保留列名和文本中的制表符、换行和反斜杠。执行计划可展开查看实际运行的 SQL 和数据库目录。

## 索引如何减少读页

运行示例后，可以在查询编辑器里试这两条语句，分别点击「对比执行计划」。

```sql
SELECT id FROM samples WHERE id IN (3, 5001, 9000);
SELECT id, amount FROM samples WHERE id IN (3, 5001, 9000);
```

第一条仅依赖索引列，可以走覆盖扫描。第二条需要读取 `amount`，系统会通过索引定位记录所在页和行偏移。若候选页太多，执行器可改走顺序扫描。

下面是先前在同一份 **100 万行**数据上记录的实验。三条路径使用同一组分散键，均匹配 70 行。覆盖扫描只查询索引列。

| 执行路径 | 数据页读取 | 索引页读取 | 解码数据行 |
|---|---:|---:|---:|
| 强制全表扫描 | 6,670 | 0 | 1,000,000 |
| B+ 树行级定位 | 60 | 14 | 70 |
| 覆盖索引扫描 | 0 | 14 | 0 |

命令行可用 `EXPLAIN ANALYZE` 查看算子树，用 `--no-index` 强制全表扫描。[索引演示脚本](demo-index.ps1) 会独立创建 10,002 行数据，校验两种执行计划的结果，并验证批量查找、更新、删除和回滚。

```powershell
.\demo-index.ps1
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

## 事务与空间回收

以下示例使用 `demo.sql` 创建的 `orders` 表。更新与删除在同一事务中发布，压缩作为下一条语句独立提交。

```sql
BEGIN;
UPDATE orders SET amount = 90 WHERE customer_id = 1;
DELETE FROM orders WHERE amount < 10;
COMMIT;
OPTIMIZE TABLE orders;
```

在 GUI 中，可以先运行 `BEGIN` 到 `COMMIT` 的整段，再单独运行压缩语句。未提交的修改可用 `ROLLBACK` 放弃。批次报错或结束时尚未提交的修改会被丢弃。交互终端内的错误处理见下文。

### 并发与保存点

显式事务从 `BEGIN` 开始固定快照，支持 `BEGIN READ ONLY`。声明 `REPEATABLE READ` 或 `SERIALIZABLE` 时，均使用同一套快照和提交校验机制。只读事务提交不会发布新版本。交互终端可逐行执行以下示例。

```sql
BEGIN;
UPDATE orders SET amount = amount + 1 WHERE customer_id = 1;
SAVEPOINT before_delete;
DELETE FROM orders WHERE amount < 10;
ROLLBACK TO before_delete;
RELEASE SAVEPOINT before_delete;
ROLLBACK;
```

- 桌面版多个显式事务可同时读写各自的快照。提交时依次获取写锁，核对本事务读过或改过的表版本，再将改动合入最新版本。自动提交写操作仍串行执行。不要用不同版本的程序同时写同一目录。
- 两个事务写入不同表且没有交叉读依赖时可先后提交。同一表有单列主键时，按主键等值读取、更新非主键列、删除以及插入可以按记录校验。引擎保留首次看到的行指针与值，提交时比较最新版本，再合入不同主键的修改。读取不存在的键也会被跟踪。范围访问、无主键表、复合主键、修改主键以及 DDL 等场景退回表级校验，可能拒绝实际没有重叠的写入。若收到 `40001`，旧事务已结束，请从 `BEGIN` 重新读取数据并重做整笔操作。
- 浏览器版在同一站点、同一库的不同标签页中测试。通过 SQL 终端分步提交时，已观察到的并发写入会在 WASM 内核中按行或表校验。IndexedDB 保存前还有一次版本检查，若此时发生新的竞争可能需要重试。整批 SQL 和自动提交仍按整库版本校验。新版本启用前先结束旧会话并关闭旧标签页。
- 交互事务内语句报错后，普通语句和提交都会被拒绝（`25P02`）。执行 `ROLLBACK TO 保存点名` 可恢复到保存点，或直接 `ROLLBACK`。同名保存点优先匹配最近一次，回滚保留目标保存点，释放时删除目标和后续保存点。
- 桌面版先同步不可变数据和索引，再将带校验的目标版本写入 `commit.wal`，随后原子替换 `current-generation`。日志保存最近一次提交的指针重做记录，重启时能修复中断或丢失的指针。日志损坏或目标目录缺失会报错。保留日志和整个数据库目录，避免使用旧版本写入升级后的库。测试覆盖进程中断，未验证物理断电，也没有逐页日志或时间点恢复。浏览器持久化由 IndexedDB 负责。

`OPTIMIZE TABLE` 会报告存活行数、压缩前后数据页数和回收页数。实测从 10,000 行中删除 9,000 行后，数据页从 **71 页压到 8 页**，查询结果保持一致。可手动压缩，也可启动维护进程按阈值触发。旧快照引用的文件会随最后一个引用释放。旧格式迁移前保留在根目录的源文件独立于已发布版本。

## 大查询配置

| 环境变量 | 默认值 | 作用 |
|---|---:|---|
| `DATASYSTEM_JOIN_BUDGET_BYTES` | 64 MiB | 右表超过阈值时，使用磁盘分区哈希连接。 |
| `DATASYSTEM_GROUP_MAX_ACTIVE` | 100,000 | 活跃分组达到上限后，将部分聚合结果写入临时文件并归并。 |
| `DATASYSTEM_SORT_MAX_ROWS` | 100,000 | 排序单段的最大候选行数。超过后分段归并。 |
| `DATASYSTEM_GUI_PORT` | 自动分配 | 指定浏览器工作台的本机端口。 |

`EXPLAIN ANALYZE` 会显示落盘算子的 `spill_bytes`。这些参数控制相应算子的策略，实际内存还受记录宽度和查询形态影响。增量索引段可通过重新执行 `CREATE INDEX` 合并，或用 `OPTIMIZE TABLE` 同时整理数据和索引。

## 并发验证

在两个终端中连接运行过示例脚本的同一库。每个单元格中的语句单独发送。

| 顺序 | 终端 A | 终端 B |
|---|---|---|
| 1 | `BEGIN;` | `BEGIN;` |
| 2 | `UPDATE scores SET score = score + 1 WHERE id = 1;` | `UPDATE scores SET score = score + 2 WHERE id = 2;` |
| 3 | `COMMIT;` | 等待 A 提交完成 |
| 4 | | `COMMIT;` |
| 5 | `SELECT * FROM scores ORDER BY id;` | |

两笔修改都应可见。重新执行一次，把 B 的条件改为 `id = 1`，两边都更新完再依次提交。B 应收到 `40001`，A 的修改仍然保留。

## 代码入口

- [SQL 命令入口](src/main.rs) 、[查询执行](src/query.rs) 和 [事务会话](src/storage/session.rs)
- [磁盘存储与事务](src/storage.rs) 和 [B+ 树索引](src/index.rs)
- [分区连接](src/join.rs)、[落盘聚合](src/aggregate.rs) 和 [Top N](src/topn.rs)
- [浏览器工作台](gui/) 和 [运行示例](demo.sql)

## 交互终端与后台维护

双击 [launch-terminal.cmd](launch-terminal.cmd) 可进入项目默认数据目录的终端。也可以指定数据库目录。

```powershell
.\launch-terminal.cmd data
```

SQL 以分号结束，可以分多行输入。输入 `.tables` 查看数据表，`.help` 查看帮助，`.quit` 退出。事务可以跨多次输入。事务内语句失败后需回滚到保存点或回滚整个事务。退出终端会放弃未提交修改。

如需自动收拢数据段和删除标记，在另一个终端启动维护进程。默认每 30 秒检查一次，单表的数据段与删除标记文件合计达到 64 个时执行压缩。可以用 `DATASYSTEM_MAINTENANCE_SECONDS` 和 `DATASYSTEM_MAINTENANCE_SEGMENTS` 调整。按 Ctrl+C 停止维护。

```powershell
.\target\release\datasystem_team.exe --maintain data
```

新写出的索引页和可容纳校验尾部的数据页带校验和，读取时检测损坏。旧页仍可读取。设置 `DATASYSTEM_TEST_FAILPOINT` 为 `before_publish` 或 `after_publish` 会在相应提交点强制退出，供独立测试数据库验证恢复边界。当前验证覆盖进程退出，尚未验证物理断电。

## 浏览器本地版与 Cloudflare Pages

浏览器版将同一套 Rust 引擎编译到 WebAssembly，由 Web Worker 执行。查询、条件发现和导入文件都在访问者设备上处理。IndexedDB 按库名保存已提交的数据和索引。两个标签页发生写冲突时，过期写入会报错，可重新执行。关闭页面会丢弃未提交事务。清除站点数据会移除这些数据库，隐私窗口中数据也可能只在当前会话有效。

构建静态站点需要 Rust、Cargo 和 Node.js。在项目根目录执行：

```sh
rustup target add wasm32-wasip1
cargo build --release --locked --target wasm32-wasip1
node browser/build.mjs
node --test browser/engine.test.mjs
```

将生成的 **dist** 目录直接上传到 Cloudflare Pages 即可，所有运行依赖均在目录内。也可用本地静态 HTTP 服务打开该目录。首次在线打开并完成离线缓存后，可在同一浏览器、同一站点断网刷新使用。Service Worker 需要 HTTPS 或 localhost。在线地址和 localhost 各自拥有独立数据库。

浏览器数据库操作目前将所选库的文件载入内存，写提交时保存整份快照，容量受浏览器内存和站点存储配额限制。后台维护进程和操作系统路径属于桌面版；浏览器中可使用 SQL 手动执行 OPTIMIZE TABLE。WASI 运行时适配使用 @bjorn3/browser_wasi_shim 0.4.2，许可位于 browser/vendor/wasi/LICENSE。
