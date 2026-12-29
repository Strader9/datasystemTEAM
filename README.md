# DataSystem TEAM

[Scale 跨平台运行与集成说明](PLATFORMS.md) 涵盖 Windows、Linux、macOS、iOS、Android、浏览器和无桌面环境。

| 版本 | 使用场景 | 启动方式 |
|---|---|---|
| [Lite 考核版](lite/README.md) | 独立 Rust 工程，3 个内核源文件，演示磁盘页、页剪枝、哈希连接和聚合 | 进入 lite，构建后运行 `demo.cmd` 或 `start.cmd` |
| Scale 大规模版 | 本仓库根工程，完整 SQL 工作台、事务恢复、B+ 树和外部算子 | 根目录构建后运行 `launch-nexus.cmd`，或用 `launch-terminal.cmd` |

两个版本分别维护，磁盘格式独立。不要将二者指向同一个数据库目录。Lite 示例库自动重置，命令行指定的数据目录可持久保存。Scale 保留原有数据目录和命令行。可在两个新库分别运行 [同一份示例 SQL](lite/demo.sql)，核对分散查找和分组统计结果。

Windows 仅打包 Lite 考核版，在根目录依次运行以下命令。Scale 保持源码开发，不参与打包。需要 Python 3.9+、Git 和 Rust。

```powershell
cargo build --release --locked --manifest-path lite/Cargo.toml
python package_editions.py
```

输出到 `editions-out`。提交源代码用 Lite-source，演示用 Lite-windows。源码包不含程序、构建目录和生成的测试数据。下文专门介绍 Scale。

## Scale 大规模版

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
| 事务 | 单语句自动提交、`BEGIN`、`COMMIT`、`ROLLBACK`、并行快照、只读事务、保存点和基于查询条件的乐观并发控制。 |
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

`SELECT`、过滤条件和 `UPDATE` 右侧支持整数加减乘除和取余。整数除法向零截断，除零与溢出会报错。`LIKE` 支持 `%`、`_` 和单字符 `ESCAPE`。存储列仍限于非空整数和文本，空输入的 `MIN/MAX/SUM` 返回 NULL。支持 WHERE 中的非关联 `IN`、`NOT IN`、`EXISTS`、`NOT EXISTS` 子查询。外连接没有匹配的列使用 NULL，`COUNT(列)` 只计非空值。当前外连接在内存中构建右表，暂不支持关联子查询。

### 第一名有多稳

Scale 扩展函数 `STABILITY` 分析按组求和的第一名。它计算从领先组至少撤销多少条贡献，才能使该组不再严格领先。分析只读，在当前事务快照中执行。可在新库运行 [稳定性演示](scale/stability.sql)。

```sql
CREATE TABLE sales_demo (id INT PRIMARY KEY, region TEXT, amount INT);
INSERT INTO sales_demo VALUES
    (1,'A',30),(2,'A',40),(3,'A',40),(4,'B',30),(5,'C',20);

SELECT STABILITY(region, amount) FROM sales_demo;
```

A 组总额 110，B 组 30，差额 80。撤销任意一条最多减少 40，撤销主键 2 和 3 则刚好追平。因此 `min_removals` 为 2，`removed_sum` 为 80，`first_20_keys` 为 `[[2],[3]]`。每个内层数组按主键定义顺序排列。它给出一种最少条数的方案，不保证撤销总额最小，也不代表这些记录有误。

- 单表需要主键，支持复合主键和 WHERE。两个参数分别是分组列和非负整数贡献列。只检查过滤后命中的金额。函数单独占用 SELECT 列表，不与其他聚合、排序、分页或连接混用。
- `LEADING` 表示存在唯一第一名。按金额降序、主键升序选择记录，任意 k 条的总额都不超过排序后的前 k 条，因此第一次达到差额的前缀就是最少条数。只展示前 20 个主键，数量和总额统计完整方案。
- `TIED` 表示已并列，最少撤销数为 0。总额相同按组键升序展示。`NO_RIVAL` 表示只有一个组，比较字段为 NULL。空输入只返回表头。
- 模型只移除贡献，其他组不变，不模拟外键级联、退款或业务联动。分组总额超过活跃组数阈值时可落盘。唯一领先时第二遍扫描只对领先组的正贡献排序，最多需要前 gap 条。排序受 `DATASYSTEM_SORT_MAX_ROWS` 控制，超限可使用临时文件。`EXPLAIN ANALYZE` 显示扫描与排序落盘字节数。

### 反推排名目标，在改数据之前试算

以下语句可接在上面的 sales_demo 建表和插入语句之后运行。每个函数单独占用 SELECT 列表，按同一份过滤后的输入计算。前四条查询不要求主键。它们只计算当前快照的结果，不写入表，也不检查假想变更是否满足其他业务约束。

```sql
SELECT RANK_TARGETS(region, amount, 30) FROM sales_demo;
SELECT WHAT_IF(region, amount, 'B', 81) FROM sales_demo;
SELECT WHAT_IF(region, amount, 'A', -80, 'C', 10) FROM sales_demo;
SELECT WHAT_IF_EACH(region, amount, amount * 9 / 10) FROM sales_demo;
SELECT STABILITY_PATH(region, amount) FROM sales_demo;
```

| 查询 | 如何看结果 |
|---|---|
| `RANK_TARGETS` | B 总额 30，追平 A 需要 80，独占第一需要 81。假定每笔新增最多 30 且其他组不变，最少需要 3 笔。省略单笔上限时 min_additions 为 NULL。 |
| `WHAT_IF` | 第二条查询模拟给 B 增加 81。B 变为 111，从第二升到第一。第三条同时调整 A 和 C，三组均为 30，并列第一。调整量按组应用一次。 |
| `WHAT_IF_EACH` | 第三个参数是每行替换后的金额。示例逐笔打九折，整数除法向零截断。可用表达式引用同一行的其他列。 |
| `STABILITY_PATH` | 按步骤返回 STABILITY 的完整方案，包含每一步的金额、累计撤销额、剩余总额、带符号的领先差额和主键列。差额小于零表示被反超。并列、没有竞争者或空输入时无步骤。 |

排名按总额降序，平分时按组键升序展示，名次遵循 RANK 规则（如 1、1、3）。to_match 是达到最高总额的最小增量。to_lead 是独占第一的最小增量，独占第一时为 0，并列第一时为 1。若反超需要超出有符号 64 位整数上限，to_lead 和对应笔数为 NULL。WHAT_IF 系列返回的 to_lead 以模拟后的结果为准。WHAT_IF 的调整组键和增量必须是字面量，未知或重复的调整组、负的模拟总额、负的逐行金额和算术溢出均报错。

模拟查询只执行一次输入计划，按旧排名和新排名分别排序。分组和排序可根据 DATASYSTEM_GROUP_MAX_ACTIVE 和 DATASYSTEM_SORT_MAX_ROWS 使用临时文件。构建发布版后运行 `node scale/check-scenarios.mjs`，用逐个尝试增量的办法核对 256 组四方竞争场景。

### 追踪贡献、反推调整方案、模拟事务

在一个新演示库中依次运行以下命令。第一条创建样例表，第二条在私有快照里试算，第三条在独立临时库里做穷举对照。

```powershell
.\target\release\datasystem_team.exe .\demo-solve scale\stability.sql
.\target\release\datasystem_team.exe --simulate .\demo-solve scale\simulate.sql
node scale/check-solve.mjs
```

| 只读 SQL | 输出含义 |
|---|---|
| `SELECT TRACE_SUM(region, amount, 'A') FROM sales_demo;` | 逐条列出 A 组贡献，按金额降序、主键升序排列。running_sum 是累计值，without_row 是去掉本行贡献后的总额。 |
| `SELECT SOLVE_SUM(region, amount, 'A', 85, 15) FROM sales_demo;` | 以 85 为目标，每条记录最多调整 15。把两条金额 40 分别改为 25、30 即可从 110 降至 85。 |
| `SELECT SOLVE_LEAD(region, amount, 'B', 90) FROM sales_demo;` | 保持其他组不变，给 B 组找到独占第一所需的最小增量。演示中主键 4 从 30 调至 111，增量 81。 |

以上函数单独占用 SELECT 列表，支持 WHERE。这里的示例使用单表和统一正整数调整上限。已达标仅返回表头，组不存在、无法达到目标或数值越界时报错。跨表和带符号的扩展用法见下文。

求解不会执行写入，也不会把唯一键、外键、变更后 WHERE 是否仍成立或并发变化纳入数学模型。可参照 [模拟脚本](scale/simulate.sql) 检验具体写入。示例的 UPDATE 仅对应样例数据。实际操作应根据主键和原值限定目标，重新查询验证。

在本地网页工作台或浏览器版 SQL 编辑器中点击「模拟并回滚」，会模拟整份编辑器内容。Ctrl + Enter 仍为正式执行。浏览器模拟绕过持久化写入。

`--simulate <数据库目录> [SQL 文件]` 可从标准输入读取 SQL。整批语句先通过白名单检查，再在同一个私有事务中运行。允许 SELECT、ASSERT、EXPLAIN ANALYZE、INSERT、UPDATE、DELETE、SAVEPOINT、ROLLBACK TO 和 RELEASE SAVEPOINT。显式 BEGIN、COMMIT、整批 ROLLBACK 和建表等指令会使整批被拒绝。成功或报错都会丢弃私有修改，不发布新数据版本。执行时可能创建临时文件。模拟不检查实际提交时的并发冲突。

### 跨表净额、逐行边界和自动验收

在新库中运行 [订单样例](scale/net-orders.sql)，再用 [模拟脚本](scale/net-simulation.sql) 检验求解结果。第一条命令建表并写入样例，第二条命令不提交业务修改。

```powershell
.\target\release\datasystem_team.exe .\demo-net scale\net-orders.sql
.\target\release\datasystem_team.exe --simulate .\demo-net scale\net-simulation.sql
```

```sql
SELECT SUM_BOUNDS(r.label, i.amount, 'East', i.floor_v, i.ceiling_v)
FROM items i JOIN orders o ON i.order_id = o.id
JOIN regions r ON o.region_id = r.id;

SELECT SOLVE_LEAD(r.label, i.amount, 'East', i.floor_v, i.ceiling_v)
FROM items i JOIN orders o ON i.order_id = o.id
JOIN regions r ON o.region_id = r.id;
```

East 的三条记录为 8、−15、2，总额 −5。第三条上下界都为 2，不能改动。其余两条分别可以在 [5,10] 和 [−20,−3] 中取整数。可达总额为 [−13,9]。West 当前为 1。把 East 的第二条记录从 −15 调到 −8 即可独占第一。这里的数值只演示推演，实际退款等历史记录可将上下界都设为原值以锁定。

| 语法 | 适用范围 |
|---|---|
| `TRACE_SUM(g,v,key)` | 支持正负贡献。按 SQL 连接结果逐条列出所有来源表的主键。一个原始行匹配多次时，每个匹配组合各计一次。 |
| `SUM_BOUNDS(g,v,key,lo,hi)` | 返回当前总额、可达的最小和最大 INT 总额、总行数、锁定行数、可上调和可下调行数。最后两项可重叠。 |
| `SOLVE_SUM(g,v,key,target,lo,hi)` | 目标可为负数。按需要调整的方向计算每行空间，优先用空间最大的记录，同额按主键排列。超出可达区间会报错。 |
| `SOLVE_LEAD(g,v,key,lo,hi)` | 对比所有其他组的净额，计算独占第一所需的最小目标，再最小化修改行数。 |
| `RANK_TARGETS(g,v)`、`WHAT_IF_NET(g,v,key,delta,...)`、`WHAT_IF_EACH_NET(g,v,expr)` | 支持负金额和负总额。原有 WHAT_IF 和 WHAT_IF_EACH 保留非负检查。 |

**数据与边界。** 金额和目标使用有符号 64 位整数。涉及小数时请先确定最小单位，例如按分存储。累计和差额用更宽的整数计算，超出 INT 的诊断值按精确十进制文本输出。上下界均为包含端点的最终值，支持整数常量、列和算术表达式，可来自关联表。每条原值必须在自己的区间内。也可用一个上限参数代替 lo、hi，以使用非负金额模式。例如 `SOLVE_SUM(g,v,key,100,budget)` 允许每行按 budget 调整，列值为 0 时锁定。边界与 WHERE 条件都按原快照计算。

**连接规则。** 支持单表、显式 INNER JOIN 和 WHERE。溯源要求每张表有主键。求解和可达区间查询从金额表出发，要求沿每条连接边通过等值条件匹配另一张表的单列主键，防止一条金额被多次调整。金额表本身可以有复合主键，输出的 key 列标识金额表中的记录。本节的基础接口拒绝自连接求解，以及修改组键、主键、连接键的方案。外连接和一般多对多求解暂不支持。STABILITY 和 STABILITY_PATH 仍使用单表非负撤销模型。

**自动验收。** 可在命令行或工作台「模拟并回滚」中用 `ASSERT (SELECT SUM(amount) FROM items) = -13 AS 'unexpected total';` 这样的语句核对样例初始值。支持两个标量的比较、EXISTS 和 NOT EXISTS。标量可以是常量或单列子查询，空结果或 NULL 不满足比较，多行或多列会报错。断言失败终止批次。只有模拟模式或显式事务才能避免之前已自动提交的写入留在库中。

**重复验证。** 构建发布版后，用 `node scale/check-bounds.mjs` 将求解结果与穷举合法赋值的最少修改行数对照，再模拟 64 组更新并检查回滚。用 `node scale/benchmark-bounds.mjs` 对比 5 万条明细在内存和落盘时的完整方案。求解器只执行一次连接，暂存金额、主键及边界。纯整数候选记录使用定长格式，带文本主键的记录保留类型标签。最大 k 项的平均调整空间不低于整体平均值，因此按所需差额除以平均空间向上取整即可安全限制候选数。同一台机器上各运行一次，排序阈值 4096 时，优化前后均输出 1598 行，累计临时写入从 5706670 降到 1600000 字节，耗时从 166 降到 60 毫秒。单次计时仅供参考。

### 一笔金额对应多条规则

在新库运行 [重叠规则示例](scale/overlap.sql)。三笔金额为 5、5、−2，每笔都匹配两条规则。普通连接求和为 16，按账单主键去重后为 8。两笔金额相同的账单仍各自保留。

- TRACE_SUM_ONCE 按金额表主键列出选定组的贡献，matches 显示原始匹配次数。
- SUM_BOUNDS_ONCE 取各次匹配的最大下界和最小上界。示例中每行可取 −3 到 8，三行合计可达 −9 到 24。
- SOLVE_SUM_ONCE 使用同一范围，最小化修改的账单数。达到 20 需要把 −2 调至 8，再把一笔 5 调至 7。

参数与对应的普通函数一致。仅在业务需要每条来源记录计一次时使用。过滤后在选定组内去重，跨组共享的账单仍可能影响其他组，请在模拟事务中检查。所有匹配的原值都要满足各自边界。普通 SOLVE_SUM 继续拒绝可能重复计数的连接。执行计划中的 DistinctSource 显示去重前后的行数和临时写入字节数。

### 跨组共享记录求解

用 [共享账本](scale/shared.sql) 建表，再用 `--simulate` 运行 [联动预演](scale/shared-preview.sql)。同一来源主键在同组只计一次，跨组则同时影响每个所属组。每行使用各次匹配所允许范围的交集，支持有符号整数。

```sql
SELECT SOLVE_GROUPS(m.team,e.v,e.lo,e.hi,'A',18,'B',21)
FROM entries e JOIN memberships m ON e.id=m.entry_id;
```

A 和 B 从 12、15 同时增加 6，只需改一条共享记录。若只指定 A 为 18，查询范围内未指定的组须保持原总额，因此需要在 B 组补偿。换用 `PROJECT_GROUPS` 可查看每组前后总额及改动行数，即使净变化为零也能看到补偿。

`SOLVE_LEAD_ONCE(m.team,e.v,'A',e.lo,e.hi)` 只增加 A 的记录，要求 A 严格领先其余所有组。与对手共享的增量不会缩小双方差距。`PROJECT_LEAD_ONCE` 展示各组结果。

求解先最小化改动主键数，再最小化调整绝对值之和。成员关系固定在筛选后的查询快照，过滤掉的组不受保护。结果仅为建议，修改会改变关联或筛选条件时应在模拟中重新核对。一般情形使用有界动态规划，超过搜索预算会报错，不能据此判断无解。

### 金额变化引起的入组与退组

[候选规则](scale/thresholds.sql) 为每条记录列出所有可能加入的组，包括当前尚未达标的组。用 [预演脚本](scale/threshold-preview.sql) 在 `--simulate` 下验证调整、组总额与回滚。

```sql
SELECT PROJECT_THRESHOLDS(r.team,e.v,r.threshold,e.lo,e.hi,'B',12,'C',0)
FROM ledger e JOIN rules r ON e.id=r.entry_id;
```

金额达到门槛（含等于）时贡献全部金额，否则贡献零。同一主键同一组的多条门槛取最低值，行调整范围仍取所有候选规则的交集。未指定的组保持原总额。结果中 `entered` 和 `exited` 分别统计入组和退组的主键数。换成 `SOLVE_THRESHOLDS` 可取得对应的主键和建议金额。

示例将 8 调到 12、11 调到 7。A 保持 19，B 一进一出从 11 变为 12，C 从 11 变为 0。不要在 WHERE 中提前排除未达标记录。求解时会重算门槛，但候选关联、门槛值、上下限和其他过滤条件在查询时确定。严格领先求解仍使用固定成员。

多组等值目标按共享关系拆分求解，锁定记录只计入初始总额。若共享记录覆盖相同的组且成员固定，求解器可按累计调整容量检查关键金额。动态门槛先检查单行最优解，再按门槛划分区间并剪枝。复杂分量仍受状态和计算预算保护，预算耗尽会报错。

### 调整后重算 JOIN 与排名

用 [分数与规则表](scale/rejoin.sql) 初始化，再通过 `--simulate` 执行 [动态排名与迁组预演](scale/rejoin-preview.sql)。

```sql
SELECT PROJECT_REJOIN_LEAD(t.team,s.v,'A',s.lo,s.hi)
FROM scores s JOIN tiers t ON s.v=t.mark;

SELECT TRACE_REJOIN(t.team,s.v,s.lo,s.hi,'A',11,'B',0,'C',3)
FROM scores s JOIN tiers t ON s.v=t.mark;
```

第一个查询发现将主键 1 从 5 提到 7 可以退出 B 并进入 A，A 从第 2 名升到第 1 名。同组重复规则只计一次。第二个查询还要求 C 达到 3，因此原本未匹配的主键 3 从 1 调到 3，进入 C。

- `SOLVE_REJOIN` 接受上下限和若干组名、目标总额对。未指定组保持总额。换成 `SOLVE_REJOIN_LEAD` 时参数为组列、金额列、目标组、下限、上限，只允许增加且调整后必须属于目标组，要求目标组严格领先。
- 用 `PROJECT_` 替换 `SOLVE_` 查看组总额、进出数量和领先模式下的排名。排名为高于本组的组数加一。分组列所在表的所有组均参与，空组计零。
- 用 `TRACE_` 替换 `SOLVE_` 查看每一步涉及的主键、组、进入或退出或留组状态和贡献差额。结果为建议，预演脚本显式执行并回滚示例更新。

REJOIN 支持不同表之间的 INNER、LEFT、RIGHT 和 FULL JOIN。可编辑表可以出现在连接链的任意位置，须有主键，调整列为非主键整数。行上下限在该表原始记录上求值。分组列须来自另一张表。同一主键在同组只贡献一次。求解时包含初始未匹配的真实记录，补空产生的行没有可编辑主键，缺少分组的记录不计入任何组。若需锁定某行，将上下限设为原值。

### 外连接的迁组与核验

加载 [部门与奖励数据](scale/outer.sql)，以 `--simulate` 运行 [外连接预演](scale/outer-preview.sql)。以下查询调整中间表 awards，显示主键 10 如何进入 A 组。

```sql
SELECT TRACE_REJOIN_LEAD(d.team,a.v,'A',a.lo,a.hi)
FROM departments d FULL JOIN awards a ON d.id=a.dept
LEFT JOIN holds h ON a.v=h.mark OR (a.v=4 AND h.mark=8)
WHERE h.id IS NULL;
```

原金额 5 匹配 holds，被 WHERE 排除。金额 6 可让 A 与 B 并列第一，严格领先需要 7。普通 SELECT 和 REJOIN 都能使用纯 OR、单侧条件及引擎支持的标量比较。每层先判断 ON，保留侧无匹配时补 NULL，最后应用 WHERE。普通 SELECT 保留重复匹配，核对贡献金额时需按来源主键和组去重。

如果 ON 和 WHERE 都不依赖金额，求解器只计算一次成员关系。总额目标复用按组拆分算法，指定名次先二分寻找单行可达的最近金额，再按需要尝试多行。动态总额求解把所有可能到达的组纳入拆分，避免漏掉初始未入组的行。

修改等值连接键时，若未匹配金额一定没有贡献，只检查可匹配键和最近的未匹配值。其他动态条件可能枚举整数范围。通用连接在内存中保存输入和中间结果。候选与条件检查、影响向量和搜索状态仍有预算限制，超限报错。固定成员的多组等值目标也支持从交叉组约束直接推导两行调整，避免遍历大额区间。

### 多表联动与指定名次

用 [三表样例](scale/ranks.sql) 建表，再以 `--simulate` 运行 [排名预演](scale/ranks-preview.sql)。示例要求 A 从第 3 名到第 2 名，求解器将主键 1 的金额从 4 调到 7。相同金额在不同租户中可以指向不同组。

```sql
SELECT PROJECT_REJOIN_RANK(t.team,p.v,'A',2,p.lo,p.hi)
FROM points p
JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark
JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0);
```

`SOLVE_REJOIN_RANK` 返回调整步骤，`TRACE_REJOIN_RANK` 逐主键列出组贡献的变化。目标名次必须等于 1 加上总额更高的组数。并列第一可满足指定第 1 名，要求独占第一请使用 `SOLVE_REJOIN_LEAD`。并列时部分名次可能无法达到。分组列所在表的全部组参与排名，空组按零计算。

指定名次允许在上下限内增加或减少任意候选行，包括只影响对手的行。需要保护的行应将上下限设为原金额。优化顺序为先减少修改主键数，再减少金额变化绝对值之和。求解器按剩余行的调整能力估算可达名次区间。对于多组总额目标，若单行无法满足，求解器可按各行的贡献变化查找互补的两行方案。

### 多表联合求解和自连接编辑

加载 [工资与奖金](scale/joint.sql)，用 `--simulate` 运行 [跨表预演](scale/joint-preview.sql)。A 组工资合计 3，奖金 1。目标为 9 时，两表各需修改一行。两条记录的主键都为 1，结果以物理表名区分。

```sql
SELECT SOLVE_JOINT(w.team,w.v,w.lo,w.hi,b.v,b.lo,b.hi,'A',9)
FROM wages w JOIN bonuses b ON w.team=b.team;

SELECT PROJECT_JOINT_RANK(w.team,w.v,w.lo,w.hi,b.v,b.lo,b.hi,'A',1)
FROM wages w JOIN bonuses b ON w.team=b.team;

SELECT TRACE_JOINT(x.team,x.v,x.lo,x.hi,y.v,y.lo,y.hi,'A',6)
FROM wages x JOIN wages y ON x.team=y.team;
```

第一个参数是组列，其后至少两组「金额列、下限、上限」。各组上下限只引用对应别名的列或常量。最后填写组名和目标总额对，未指定的组保持原总额。`_RANK` 以组名和目标名次结尾，允许并列。`_LEAD` 以目标组名结尾，要求严格领先，只允许增加目标组记录。三种目标均有 SOLVE、PROJECT 和 TRACE 接口。求解只给出建议，预演脚本显式执行示例修改并回滚。

- 相同单元格通过多个别名或连接路径命中同一组只计一次，所有命中范围取交集。跨组共享的修改影响每个所属组。外连接补空行不计贡献。不同长度的主键以 NULL 补齐输出列。
- 可编辑同表的多个非主键整数列。自连接中只指定一个贡献别名时也可用 REJOIN。按物理表、完整主键、列名识别单元格，同一单元格经多个别名进入同组时只计一次。多列模式的 SOLVE 和 TRACE 追加 source_column。优化目标依次为修改单元格数、金额变化绝对值之和。PROJECT 的 changed_rows 按物理行去重。
- 未改变成员关系的联合求解仍可按 DATASYSTEM_GROUP_MAX_ACTIVE 落盘去重。固定成员且可调整记录各自只影响一组时，多行排名按累计可调额度和并列临界值求解。动态连接的 OR 各分支都按同一列等值匹配时可合并索引。宽矩阵下，二选一的精确总额目标可沿各组的可达极值传播必选项，也可尝试稀疏的一行排名或两行总额方案。

### 同时修改两侧连接键

加载 [发票与抵扣数据](scale/coupled.sql)，用 `--simulate` 运行 [双表改键预演](scale/coupled-preview.sql)。

```sql
SELECT TRACE_JOINT(i.team,
    i.code,1,3, i.amount,4,4000000000,
    c.code,3,5, c.amount,2,2, 'A',12)
FROM invoices i JOIN credits c ON i.code=c.code;
```

两条记录原先不匹配。将发票代码从 1 调到 3、抵扣代码从 5 调到 3 后，A 组总额为 3 + 4 + 3 + 2 = 12。列出的连接键也参与求和。两列金额没有写入，但因新连接开始贡献，TRACE 以 step 0 标出这些间接变化。SOLVE 只列出两条实际修改建议。所有建议作为一个整体核验，不保证中间步骤已经满足目标。

当 ON 或 WHERE 依赖可编辑列时，求解器在内存快照中按改动数量搜索，同时更新同一表的所有别名，再重算各层连接与筛选。初始不匹配的记录也参与候选，调整范围根据原始记录求值，多别名约束取交集。只影响金额的列在每个候选关系下独立求解。仍不允许修改主键或分组列。

动态联合搜索受 200 万次重算工作量和 64 个关联相关单元格的修改深度限制，其他求解路径也有各自的预算。超限会报错，不能据此认定无解。

### 分析窗口

支持 ROW_NUMBER、RANK、DENSE_RANK、NTILE、LAG、LEAD、FIRST_VALUE、LAST_VALUE，以及 SUM、COUNT、MIN、MAX 的窗口形式。参数使用列名，COUNT 也接受 *。LAG 和 LEAD 的偏移量为非负整数字面量，默认偏移一行，超出分区时返回指定常量或 NULL。NTILE 将余数优先分给前面的桶。

以下示例取自 demo-advanced.sql，按地区查看上一条成绩、累计总分和最近两条记录的最高分。

```sql
SELECT id, region, score,
       LAG(score) OVER (PARTITION BY region ORDER BY id) AS prev_score,
       SUM(score) OVER (PARTITION BY region ORDER BY id ROWS UNBOUNDED PRECEDING) AS running_total,
       MAX(score) OVER (PARTITION BY region ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) AS recent_best
FROM scores ORDER BY region, id;
```

聚合与首尾取值省略帧时，按排序键累计到当前并列组末尾。没有排序键时覆盖整个分区。显式 ROWS 支持前后行数、当前行及无界端点，建议加入唯一排序键以确定并列行顺序。排名和偏移函数按分区计算。相邻且分区、排序键相同的窗口共享排序，滑动聚合增量维护区间。仍需在内存缓存过滤后的输入及窗口结果，暂不支持显式 RANGE、GROUPS、命名窗口或同层分组与窗口混用。

发布版构建后可用 Node.js 24 执行 `node scale/check-windows.mjs`，与内置 SQLite 逐行核对 16 组窗口查询。

### 约束、窗口与统计信息

在空库运行 [示例脚本](demo-advanced.sql)。可在浏览器工作台的“本地文件”打开脚本，选择“运行整份脚本”。结果中每个区域各自排名，同为 90 分的两条记录并列第一，客户 4 没有订单，外连接仍保留该行。

- 支持列级和表级 `PRIMARY KEY`、`UNIQUE`、`REFERENCES` 及表级复合键。主表被引用的列必须有匹配的唯一键。按语句校验并在提交合并后复检，当前以扫描及内存键集合为主。重复键返回 `23505`，悬空引用返回 `23503`。不支持级联或延迟校验。主键约束不会自动创建物理索引。
- 用 `ANALYZE TABLE scores;` 收集整数列统计。每列最多保留 2,048 个抽样值。多列各自有可用索引时，按估算命中行数和区间数选择候选，实际访问代价过高时仍可回退到顺序扫描。`EXPLAIN ANALYZE` 的 `candidate_column` 是从 1 起算的列号，`estimated_rows` 是单列估计值。修改数据会使旧统计失效，需要重新分析。多表等值内连接也会使用这些统计信息。

### 查询与写入细节

- 整数索引可处理 `BETWEEN`、`NOT BETWEEN` 和同列的多个 `OR` 条件。区间重叠时先合并，跨字段条件保留完整谓词校验。
- 插入可以显式指定全部列并改变顺序，例如 `INSERT INTO samples(amount,id) VALUES (30,10);`。更新仍报告匹配行数，只有字段值发生变化的行才追加数据和删除标记。
- 落盘连接按需创建分区文件。外部分组每层最多保留 15 个临时段，最后一轮最多合并 16 段并直接输出。读快照异常退出后，下一次无活跃读者的写事务可清理带引擎标记的遗留快照。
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

- 桌面版多个显式事务可同时读写各自的快照。显式写事务并行校验读写集、合并变更、检查约束并准备 WAL。发布时持有写锁并再次核对基线版本。若被其他提交抢先，会基于新快照重新验证，最多尝试两轮，之后持写锁完成。真实读写冲突仍需应用重试整个事务。单条自动提交的 INSERT、UPDATE、DELETE 同样并行准备，基线过期时重新执行语句，提交成功才输出影响行数。自动提交的建表、建索引和维护操作仍使用独占写锁。不要用不同版本的程序同时写同一目录。
- 事务会记住单表查询、更新和删除的筛选条件，包括没有命中任何行的条件。提交时若表的版本发生变化，引擎按页对比原快照与最新版本的匹配行及位置。新行进入范围、旧行被删除、移出或被修改时返回 `40001`。请从 `BEGIN` 重试。回滚到保存点仍保留已读取的条件。
- 两笔不相交的范围更新可先后提交，无需主键。引擎在最新版本上重新分配追加页，合并删除标记，并再次验证约束。冲突复核可能扫描全表。无条件读取依赖整表，连接查询、DDL、空间整理等仍采用保守的表级校验。并发修改可能触发唯一键或外键错误。
- 浏览器版在同一站点、同一库的不同标签页中测试。通过 SQL 终端分步提交时，已观察到的并发写入会在 WASM 内核中按行或表校验。IndexedDB 保存前还有一次版本检查，若此时发生新的竞争可能需要重试。整批 SQL 和自动提交仍按整库版本校验。新版本启用前先结束旧会话并关闭旧标签页。
- 交互事务内语句报错后，普通语句和提交都会被拒绝（`25P02`）。执行 `ROLLBACK TO 保存点名` 可恢复到保存点，或直接 `ROLLBACK`。同名保存点优先匹配最近一次，回滚保留目标保存点，释放时删除目标和后续保存点。
### 桌面版日志与恢复

写者先同步尚未对读者公开的不可变文件和独立的重做副本。每个文件按 4 KiB 分页计算 CRC32，`commit.wal` 保存最新版本名、文件长度、时间戳、分页校验值及清单校验值。原子发布该清单是提交点，随后同步独立清单镜像 `commit.mirror`，再替换 `current-generation`。重做目录 `.redo-*` 与数据文件独立，未改动的日志副本可跨版本复用。通常要为额外一份数据库预留空间，提交期间可能需要更多。

打开库时会检查指针、文件缺失、长度和修改时间，并核对可疑文件。指针不一致或清单缺失、损坏、不同步时自动进行完整扫描。主清单损坏时，若镜像与已有指针冲突则停止恢复。Windows 与 Linux 还会比较版本指针的文件时间与系统运行时长，推断指针早于本次启动时自动全量检查。系统时钟变化、休眠或无法读取运行时长可能影响判断。完整扫描还能发现长度与时间戳都没变化的损坏。请先备份整个库并关闭旧程序，在项目根目录运行以下命令，路径替换成要检查的**桌面版**库。

```powershell
cargo run --release --locked -- --recover .\data
```

`repaired_files` 表示替换的数据、索引或元数据文件数。损坏文件先在临时文件中重建并校验，确认通过后原子替换。恢复途中进程退出可以再次运行。完整扫描按页从数据与重做副本中选取 CRC 正确的内容，可修复两份文件中不同页的损坏。两份清单都损坏或同一页无有效副本时停止恢复。故障注入覆盖进程中断和文件撕裂，实际断电持久性还取决于文件系统和设备是否兑现刷盘请求。旧版 DSW1 日志只支持指针恢复，升级后首次写提交生成 DSW2。不要混用不同版本的程序写入同一个库。该方案保留最新提交，不提供任意历史时间点恢复，也不能代替异地备份。浏览器持久化由 IndexedDB 负责。

`OPTIMIZE TABLE` 会报告存活行数、压缩前后数据页数和回收页数。实测从 10,000 行中删除 9,000 行后，数据页从 **71 页压到 8 页**，查询结果保持一致。可手动压缩，也可启动维护进程按阈值触发。旧快照引用的文件会随最后一个引用释放。旧格式迁移前保留在根目录的源文件独立于已发布版本。

## 多表连接顺序

[三表实验](demo-join.sql) 在空库中创建两张各有 40 行的表和一张只有 1 行的表。前两表按重复键连接会产生 1,600 行，先连接选择性更高的两表只产生 1 行。最终查询均返回 40 条匹配。查看 `EXPLAIN ANALYZE` 中的 `Join Order`、估算行数和下层连接的实际 `rows_out`。

- 3 至 10 个输入的等值内连接按连通子集做动态规划。11 个及以上使用贪心扩展。优化器估算哈希表构建、探测和中间结果的代价，搜索左深树。无统计信息时使用页数估算。估计值不等于实测时间。
- 整数范围条件可在连接前过滤。执行完毕后恢复 SQL 字段位置，再检查完整条件。混合查询中，开头连续的等值内连接也可参与搜索。需要确定性输出时请指定含唯一键的 `ORDER BY`。
- 当 WHERE 条件能排除补 NULL 的行时，优化器可把 LEFT、RIGHT、FULL 缩减为单侧外连接或内连接。连续等值 LEFT JOIN 会在满足 ON 依赖的候选中优先选择预计扇出较小的表，计划显示 `method=left-dependencies`。未缩减的 RIGHT、FULL 保留顺序。
- INNER、LEFT、RIGHT、FULL 支持单列比较 `< <= > >= <>`。执行器对右表排序后用二分查找定位匹配区间，计划显示 `Sorted Range Join`。范围连接与外连接需要右表能装入内存。哈希分区预算适用于等值内连接。
- 可设置环境变量 `DATASYSTEM_FIXED_JOIN_ORDER=1` 强制按 SQL 的连接顺序执行，取消该环境变量后恢复优化。对照测试见 [tests/join_order.rs](tests/join_order.rs)。

## Scale 千万行验证

在仓库根目录构建发布版后运行 `node scale/benchmark.mjs 10000000`，需要 Node.js 18 或更新版本。脚本在独立临时目录生成两列整数，导入、建索引、全表计数，用固定种子选 70 个分散键，分别核对索引与全扫的逐行结果，最后执行完整恢复检查并清理。预留至少 3 GiB 临时空间。省略行数时默认 100 万行。

Windows 本机之前的两路归并实测如下，时间包含启动进程，受磁盘缓存和硬件影响。此实验验证这组工作负载，不代表最大容量、并发吞吐或其他数据库的相对性能。

| 行数 | CSV 导入 | 建索引 | 索引查询 | 全扫查询 | 读取数据页 / 索引页 |
|---:|---:|---:|---:|---:|---:|
| 1,000,000 | 2628 ms | 562 ms | 35 ms | 319 ms | 70 / 87 |
| 10,000,000 | 9184 ms | 5368 ms | 50 ms | 2447 ms | 70 / 126 |

CSV 路径使用两遍流式读取。第一遍推断类型并保留八行预览，第二遍连续写入新表的数据页，提交前核对记录数和内容 CRC32。建议大文件走桌面命令行。JSON 和 Excel 仍需完整解析。B+ 树构建使用最多八路归并，按键值和记录指针排序。最后一轮直接写入叶页，省去最终临时文件的写入和回读。每层最多保留七个待合并的临时文件，内存仍需存放上层节点和表的可见性信息。

八路归并后，默认配置下重跑千万行，建索引耗时 3,955 ms，70 个键与全扫结果一致，恢复检查无需修复。另将 DATASYSTEM_INDEX_RUN_KEYS 设为 8192，运行 node scale/benchmark.mjs 1000000 强制产生 123 个排序段。两路和八路各测一次，建索引分别耗时 857 ms 和 536 ms。单次计时仅作参考。

### 大规模模拟查询验证

构建发布版后运行 `node scale/benchmark-scenarios.mjs`。脚本在独立临时库中导入 100 万行、10 万组，用 WHAT_IF_EACH 按行调整金额，比较内存与落盘执行的全部输出，检查执行计划后自动清理。内存模式把分组及排序阈值设为 100001，落盘模式都设为 8192。

本机各运行一次，外部分组从两路改为最多十六路归并后，落盘查询从 6533 ms 降至 3360 ms，计划所报累计临时写入从 474498931 字节降至 197893206 字节。该值包含分组与排序重复写入，不是峰值空间。两次输出均与各自的内存执行逐字节一致。时间包含进程启动和结果传输，受缓存及硬件影响。

排序也改为最多十六路归并后，最后一轮直接输出，分页在归并时保留前 OFFSET + LIMIT 行。相同脚本本机一次复测，落盘查询 2367 ms，累计临时写入 144290154 字节，输出仍与内存执行一致。

## Scale 独立求解与资源预算

构建原生 release 后，PowerShell 可直接把 JSON 交给求解器，无需数据库目录。

```powershell
Get-Content -Raw scale/model.json | & target/release/datasystem_team.exe --solve-model
node scale/check-models.mjs
node scale/check-concurrency.mjs
node scale/benchmark.mjs 100000000
```

每个变量从 `variables` 对应数组中选择至多一个方案。每个方案有同一变量内唯一的非零整数 `delta`，以及与 `target` 等长的整数向量 `effects`。保持原值时影响为零。目标向量减去所选影响之和得到剩余差距。

- `goal=exact` 要求所有差距为零。`goal=at_least` 要求所有差距不大于零。
- `goal=rank` 另传从 1 起算的 `rank`。每一维表示一名对手领先的分数，名次等于仍有正差距的对手数加一。
- 先最小化改动变量数，再最小化改动绝对值总和。结果 `edits` 给出从 0 起算的变量下标和改动值，`movement` 为总改动量。示例的最优结果改动 4 个变量，总量为 6。

通用求解器按剩余可达区间、排名范围和精确目标的公约数条件剪枝。相同剩余向量仅保留代价最低的路径。下列环境变量接受正整数。

| 参数 | 默认值 | 作用 |
| --- | ---: | --- |
| `DATASYSTEM_SOLVER_DOMAIN_CELLS` | 500000 | 搜索前候选总坐标数超过阈值时落盘，每个选项含一个改动值 |
| `DATASYSTEM_SOLVER_STATES` | 100000 | 每批状态达到阈值时写出有序临时文件，宽向量另有坐标数阈值 |
| `DATASYSTEM_SOLVER_STEPS` | 10000000 | 单次动态规划的候选扩展预算 |
| `DATASYSTEM_SOLVER_SPILL_BYTES` | 1073741824 | 本次求解累计写入预算，含多轮归并 |

临时记录带 CRC32 校验。独立命令的 `spill_bytes` 和联动查询执行计划的 `solver_spill_bytes` 记录累计写入量。超预算会报错，不能据此判定无解。搜索前仍需在内存中构造候选域，独立模型最多 10 万维，包含保持原值选项共最多 400 万个影响坐标。状态阈值无法限定进程总内存。

`check-models.mjs` 分别用两种状态阈值核对 48 个固定种子模型，每个模型穷举 81 种组合。`check-concurrency.mjs` 运行 16 个写进程和 8 个读进程，检查 96 次自动提交后的余额、800 次快照的总和与单调性，以及恢复检查结果。原生自动提交与显式写事务提交共用两个跨进程写入名额，两个名额都被占用时，排队者获准后直接走串行写入路径。乐观提交在准备日志前检查版本，发布时再次验证。Windows 上短暂的文件占用只重试同一次重命名。显式事务遇到冲突仍需调用方处理。

## Scale 磁盘候选与分区求解

通用动态规划在搜索前最多执行 8 轮区间传播。每次测试选项时先扣除当前变量对上下界的贡献，删除无法满足精确值、最低值或名次的选项后立即更新边界。达到轮数上限后仍会执行精确搜索。候选落盘发生在传播和排序后，按变量顺序读回，临时文件与搜索状态共用写入预算。模型解析、传播、剩余上下界和公约数仍需内存。

原生版还支持独立的固定名额最小代价问题。输入为无文件头的小端无符号 32 位整数流，每个整数是一行的代价，每行最多选一次。下面的命令选出恰好 4096 行，使用 4 个工作线程。请在运行期间保持输入只读，并为每个同时运行的任务使用不同的检查点目录。

```powershell
& target/release/datasystem_team.exe --solve-quota costs.u32 4096 checkpoints 4
node scale/check-quota.mjs 100000000
```

名额范围为 1 到 100000，线程数为 1 到 32。输出 `selected` 按代价和从零起算的行号排序，`cost` 为总代价。每个分区最多 1048576 行。局部排名在名额之外的行，至少已有足够多的同行排在它前面，因此全局合并只需各分区的入选集。线程共享一个输入文件，串行读取各自的数据块，并行计算局部结果。

重跑同一命令即可续算，允许更换线程数。检查点按分区位置、长度、名额和数据 CRC32 匹配，恢复时会重读输入，检查已选行、排序和截止位置。未完成的分区重新计算，`reused` 统计复用的分区。检查点损坏会报错，可换用空目录重新求解。检查点独立保存，不受动态规划临时文件预算控制。每个完整分区约需 32 加上名额乘以 12 字节，旧版本文件需自行清理。

Windows release 单次验证中，1 亿行候选代价为 0 到 99999999 的一个排列。选 4096 行的理论最低总代价为 8386560，脚本还逐项核对原始行号。96 个分区首次 4 线程求解用时 2037 毫秒，复用 48 个分区和全部分区也都得到同一方案。另一次在写完 4 个分区后终止子进程，再用 4 个线程续算通过。计时不含生成输入文件，系统缓存和同时运行的测试会影响结果。

固定名额问题允许跨分区直接合并。任意多维联动模型仍使用通用求解器，暂不支持上述分区恢复。

## Scale 流式联动求解

原生版可在独立工作目录构造模型，按变量依赖拆分分区，协调总额和名次。示例的最优方案是修改三个变量，总改动量为 8。

```powershell
& target/release/datasystem_team.exe --solve-stream scale/mixed.jsonl target/mixed-run
node scale/check-mixed.mjs
node scale/check-stream.mjs 100000000
```

### 模型与分区

JSONL 第一行描述目标。影响向量按 `exact`、`minimum`、`gaps` 的顺序拼接，三组都可省略，总宽度为 1 到 100000。前三者分别表示要求精确达到的值、至少达到的值、每名对手的初始领先量。必须给出 `rank`，没有对手时填 1。求解后的名次为剩余正差距数加一，同分不计为领先。

后续每行是一个变量的选项数组，每个选项含非零整数 `delta` 和等宽整数数组 `effects`。同一变量的改动值必须互异，默认可不改。先最小化修改变量数，再最小化改动绝对值之和。输出 `edits` 的下标从第一行变量起按零编号。输入逐行写入规范化模型，内存保留偏移、依赖关系、单行选项和协调结果。

求解器将任一选项可能共同影响的坐标合并为连通分量。设置 `shared_first=true` 时，第一个等式作为公共总额单独协调，避免所有分区因这个等式合并。各分区依次搜索，逐层更新剩余可达范围。每个分区按仍领先的对手数和总额贡献保留最低代价方案，全局再组合出目标名次和精确总额。其余跨区依赖会自动合并。分区摘要及全局组合仍在内存中。

### 断点与预算

每完成一层变量，程序将分区状态和编辑路径写入临时文件，同步并发布带 CRC32 的检查点。重新运行相同命令时会重建并逐字节核对规范化模型，复用已完成的层，再执行全局协调。`resumed_layers` 是各分区复用层数之和。模型不符、检查点损坏或工作目录被占用时返回错误。更换任务请使用新目录。

`DATASYSTEM_SOLVER_STATES` 控制分区搜索状态落盘。`DATASYSTEM_SOLVER_SPILL_BYTES` 统计本次模型、检查点和临时状态写入预算。`DATASYSTEM_SOLVER_STEPS` 分别限制本次候选扩展次数和全局组合次数。预算不足时可调高后重跑。未完成的层会重新计算，检查点不会自动删除。

### 亿行三表关联验证

在模型和工作目录后追加事实文件路径，可启用两次多对一等值关联。此时 JSONL 只含头行，另提供 `links` 和 `profiles` 两张以零为起点的稠密维表。事实文件每行占 8 字节，依次为小端 u32 键和正改动值。每行可选一次，影响为 `profiles[links[key]]`，缺失键报错。该路径要求影响和精确目标非负，关联键固定。每类保留满足等式上限或使其影响的所有下限与排名差距饱和所需的最低成本候选，最多保留 400 万个代表变量。

Windows release 单次验证读取一亿条事实记录，关联 16 条映射和 8 种影响向量。13 个坐标包含公共总额 17、4 个局部等式、4 个下限和 4 个对手差距，要求第 3 名。同效压缩后 24 个代表变量分为 4 个分区，搜索扩展 88 次、协调组合 48 次。最终选中 12 行，总改动量 95，与独立枚举一致。首次运行 1158 毫秒，恢复 2 层用时 951 毫秒，恢复 24 层用时 699 毫秒。计时含重读事实文件，不含生成数据，受系统缓存影响。

这项实测覆盖可压缩的固定关联模型。任意 SQL JOIN、编辑关联键和一亿个互不等价变量的联合搜索仍未验证。`check-mixed.mjs` 另对 48 个带正负改动的多选项模型穷举 34992 种组合，核对可行性及两级最优成本。

## Scale 亿行验证

Windows 原生 release 单次实测，测试期间有其他回归任务并行运行。两列整数表共 100,000,000 行，金额为编号对 991 取余。导入 103.809 秒，建索引 49.893 秒，计数 39.261 秒，双列求和 41.902 秒。编号和 5000000050000000、金额和 49499929738 均符合生成公式。

固定种子抽取 70 个键。B+ 树查询 191 毫秒，禁用索引扫描 31.539 秒，两者逐行符合预期。执行计划显示 70 次探测、147 个索引页、70 个数据页及 70 行解码。恢复检查 7.491 秒，修复文件数为零。以上覆盖存储与查询，未对一亿个可编辑变量执行组合求解。

## 大查询配置

| 环境变量 | 默认值 | 作用 |
|---|---:|---|
| `DATASYSTEM_INDEX_RUN_KEYS` | 262,144 | 单个排序段的最大索引项数。每项原始数据 16 字节，超出后临时落盘。 |
| `DATASYSTEM_JOIN_BUDGET_BYTES` | 64 MiB | 等值内连接的右表超过阈值时，使用磁盘分区哈希连接。 |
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
- [条件校验](src/storage/versions.rs)、[恢复日志](src/storage/wal.rs) 和 [连接规划](src/query/join_order.rs)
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

新写出的索引页和可容纳校验尾部的数据页带校验和，读取时检测损坏。旧页仍可读取。设置 `DATASYSTEM_TEST_FAILPOINT` 为 `after_frames`、`before_publish`、`after_wal`、`after_publish` 或 `during_recovery` 会在相应提交点强制退出，供独立测试数据库验证恢复边界。当前验证覆盖进程退出，尚未验证物理断电。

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

## 原生数据库物理校验与备份

```sh
datasystem_team --verify data
datasystem_team --backup data backup-001
datasystem_team --verify backup-001/db
```

适用于已提交 DSW2 日志的原生数据库。校验在发布共享锁下检查双清单、当前版本指针、文件集合、长度及主数据和重做副本每页的 CRC32，不执行修复。它不能验证业务约束，也不能抵御恶意篡改。失败时先保留原库和错误信息，在隔离副本上评估 `--recover`，修复后重新校验。

备份目标必须位于源库外，父目录已存在，目标目录尚不存在。准备足够空间存放主数据和重做副本。在发布共享锁内用硬链接固定主数据和重做副本，完成固定后释放发布锁，再复制数据并回读目标。校验通过才将临时目录改名为 db。固定阶段会推迟提交，链接失败时改为在锁内打开两份文件，释放锁后从文件句柄复制。此时需要约两倍清单文件数的可用句柄，耗尽时备份失败，不回退到持锁复制。文件系统应支持打开后删除或延迟删除。源库需要可写的快照空间。中断可能留下空目录或 .partial- 前缀目录，重试时使用新名称。仅使用校验通过的 db 子目录，切勿把外层目录当作数据库打开。

恢复演练时将备份的 db 子目录完整复制到新的隔离路径，运行 `--verify` 并核对关键业务查询。停写并保留旧库后再切换应用路径。这是整库快照，无法恢复快照之后的写入。请独立保存异机副本并定期演练。运行 `python scale/check-backup.py` 可对 release 程序执行临时库故障测试。

### 冷备轮换与故障演练

使用 Python 3.10+ 和本仓库 release 程序，在受信任的存储上为每个源库使用独立归档目录。限制该目录及父目录的写权限。以下命令分别刷新和校验当前冷备。

```sh
python scale/standby.py archive --refresh-from data
python scale/standby.py archive
```

每次刷新创建独立全量副本，记录版本、开始和校验时间，再原子替换 CURRENT。检查命令校验路径、回执和副本，成功时输出 db 路径。失败不会自动切换到旧版本。回执用于排查操作记录，不具备防篡改能力。所有版本都会保留，需要监控容量。发布者意外退出可能留下 .publishing 目录，确认没有发布者后才可人工移走。恢复前隔离原写入端，复制核验后的版本到新路径，核对业务数据后再切换。快照之后的提交可能丢失，未实现实时复制或自动选主。

新提交、修复及备份写入 .wal-required，请连同隐藏文件一起保存。标记存在而双清单同时丢失时拒绝打开，避免将损坏库初始化为空库。旧库首次升级前请保留副本。模拟丢失、撕裂页与进程退出无法证明设备物理断电安全。求解模型、分层状态与配额检查点在 Unix 发布后同步父目录，Windows 分层状态使用写穿替换。

### 连续写入验证

`node scale/check-concurrency.mjs 4` 在同一临时库反复执行 16 写进程和 8 读进程，每轮核对 96 次更新、800 次快照、恢复结果和物理校验。手动运行兼容性工作流时 Linux 追加 100 轮。自动提交的 DML 在表的追加和删除段合计达到 32 且数据不超过 256 页时，在事务内合并并重建索引。这会增加触发合并的单次写入开销。更大的表仍需安排维护。

### Linux 同机主备请求服务（实验）

在受信任的本地文件系统上运行。使用专用非特权账户持有已提交的数据库、独立的服务状态目录和专属副本目录。禁止客户账户直接访问数据库、日志和副本，禁止其他进程写库或共用该副本目录。服务状态目录由服务账户所有，建议 0750，组仅授予客户端。roles.json 由服务账户所有，建议 0600，例如 `{"1001":"reader","1002":"writer"}`，键为 Linux UID。预先创建状态目录，构建 release 后，在两个进程分别执行相同命令。

```sh
python3 scale/gateway.py data service-state service-replicas
```

候选进程阻塞等待数据库 gateway.lock 的排他 flock。只有持锁者恢复、校验、刷新副本并监听 service-state/scale.sock。执行引擎子进程继承锁，避免旧写请求尚未退出时交接。等待者在持锁进程退出后竞争接管，客户端须重新连接。进程卡死不会自动抢锁。主库丢失时应停服务并按冷备流程人工恢复。仅限单机进程故障，未实现跨主机共识、网络分区选主或磁盘故障自动切换。

每个连接发送一行 UTF-8 参数请求 JSON（含换行最多 1 MiB），读取一行 JSON。服务按 SO_PEERCRED 取得 UID，每次读取策略。reader 使用 --request-read-only 在 SQL 解析后限制为查询，writer 可额外插入、更新和删除。未授权默认拒绝。该权限仅覆盖服务入口，不限制直接访问文件的账户。audit.jsonl 记录选主、请求标识、用户、派发、结果、发送失败和复制事件，不记录 SQL 明文及参数。记录不是防篡改日志。缺少完成记录、连接中断或返回 uncertain 时先核实主库，不要自动重试写入。

服务串行处理请求，写入后在回复成功前生成并校验独立全量副本，空闲时约每秒检查版本。主库提交与副本发布并非原子操作。每次刷新保留旧版本，需规划容量、监控延迟及归档，不适合高频大库写入。此模式不提供增量日志流复制。运行 `python3 scale/check-gateway.py` 可在临时目录演练角色拒绝、复制和终止主进程后的接管。

### 多节点发布实验（Linux，小库专用）

`scale/gateway.py --cluster` 把 etcd v3 当作权威提交存储。它与前面的单机模式分开部署。使用专用的 etcd 集群和独立命名空间，只有受信任的服务账户可读写。远端使用 HTTPS，配置中 ca、cert、key 是服务账户可读的证书文件路径。明文 HTTP 仅允许本机 IPv4 回环测试。示例 cluster.json 如下。

```json
{"name":"demo","servers":["https://db1:2379","https://db2:2379","https://db3:2379"],"ca":"/etc/scale/ca.pem","cert":"/etc/scale/client.pem","key":"/etc/scale/client.key","ttl":30}
```

初始化只执行一次。先停写旧库，确认其物理校验通过。为每个候选服务准备独立的私有工作父目录、状态目录和角色策略，使用相同的集群配置。第三个位置参数在集群模式下保留以兼容单机接口。不要在同一状态目录混用两种模式。

```sh
python3 scale/gateway.py seed-db state unused --cluster cluster.json --bootstrap
python3 scale/gateway.py workspace state unused --cluster cluster.json --audit-key /etc/scale/audit.key
```

初始化从核验快照上传，只在空命名空间创建头记录。初始化进程退出后等租约过期。每台候选主机运行第二条命令，使用本地 Unix 套接字，客户端需自行发现并重连当前服务。新候选者先从最新已提交快照建库。在线候选者从线性一致读取的下一修订号开始订阅 etcd Watch，提交或租约删除事件唤醒候选者。连接中断、空闲超时或历史压缩后重新读取权威版本。遇到积压时逐版追赶，每次优先复用本地校验通过的重做页，拉取缺失或损坏的页并运行 --recover 和 --verify。竞选租约时要求权威头仍匹配，避免落后副本当选。事务在私有目录执行。服务扫描重做副本，按 4096 字节分块，以 SHA-256 标识页，只上传缺失块。一次 etcd 条件事务同时比较领导者令牌和前一版本，并将后继记录与新头原子发布。追赶期间发现后继记录丢失或前序摘要不匹配时停止服务。失去租约或多数派时不得用私有目录继续对外服务。发布事务丢失响应时，网关重新读取权威头和领导者令牌。只有头记录逐字节匹配本次唯一版本且令牌仍属于当前进程时才确认成功。无法确认时不重发事务。客户端断线时仍需核实结果，避免重复提交。应由进程管理器重启异常退出的候选者。

跨机部署时，在各节点配置文件用字符串字段 `cluster_id` 固定预检返回的集群编号。客户端在写入前探测目标并检查响应编号。仍需独立的双向 TLS 和稳定的端点路由，探测无法保证两次请求之间路由不变。升级前停止所有旧候选者。新读端兼容旧版内嵌 WAL，新写端将每次发布的完整 commit.wal 拆成 64 KiB 原始块，按版本和偏移上传，恢复时验证长度与整份 SHA-256，再由内核恢复并核验。复制层按块校验 DSW2 的 CRC32、每个文件的页数和日志摘要。发布时先读日志元数据，再分块上传并比对两轮摘要。恢复时边校验边写入新工作区的 .receiving-wal，准备完成后替换 commit.wal。内嵌日志兼容路径和 Rust 内核仍可能读取整份日志。

可在配置中设置 `"history_limit": 1000`，从首次启用的提交开始保留最近 1000 条后继链接及对应恢复窗口。策略写入头记录，其他节点自动继承，不支持在线改值。发布新头的同一事务删除窗口外的链接和对应 WAL 块。落后到窗口外的同一条复制链可从最新头重建，窗口内缺链仍停止。默认不回收。启用回收后，新分块清单按版本隔离，与对应 WAL 在同一事务回收。启用前历史和旧版共享清单不自动清理。旧候选者无法读取按版本隔离的清单，升级需同时停止旧进程。etcd 历史修订压缩及磁盘空间整理仍需单独管理。

#### 共享页和孤立对象回收

所有候选者须使用相同版本，命名空间须由该集群独占。新集群初始化时应设置 history_limit。已有保留窗口的旧集群开启 gc_interval 后，网关在缺少回收起点时记录 collection_waiting，首次发布时写入 track_from。当最早保留版本推进到带页表摘要的新版本时，在同一发布事务中建立回收起点。例如 history_limit 为 2 时需要发布 3 个新版本，期间允许重新选主。不会加速淘汰旧提交。无新写入时继续等待，发现窗口外的额外后继链接则拒绝清理。未设置保留窗口且仍有历史链接的集群可用核验后的完整备份初始化新命名空间，旧历史仍留在原集群。

配置 `"gc_interval": 3600` 可按秒开启回收，默认 0 关闭。网关使用单个后台线程扫描，每次结束后再计算下次间隔。扫描期间可以发布新版本。清理阶段按链连续追赶并复查待删对象，旧标记留到下轮再淘汰。配置 `gc_seconds` 为正整数，默认 300。预算从扫描待删键开始，在追赶每个后继之前检查，单次网络或解析操作可能超时。初次标记和每次追赶分别固定在一致的 etcd 修订号。若积压跨过整个保留窗口，重新标记当前窗口，保留原索引和扫描位置。删除事务因本地新提交而比较失败时，先更新标记并重新检查待删页，再重试该批。旧标记可能让部分垃圾延后到下轮释放。超出预算、历史已压缩而不可读或失去领导权时停止本轮。

每次发布在复用页面前向 etcd 写入唯一的 upload-epoch，新增一次条件写入。清理线程用短临界区取得已完成上传的标识，在锁外发出删除请求。事务同时核对上传标识，因此延迟到新写入已复用页面、尚未发布新头时的删除请求也会被拒绝。所有候选节点必须一起升级。审计事件 collection 记录扫描起始版本数和唯一引用页数、补追版本数 caught_up、跨窗口次数 rebased、删除重试次数 retries、索引逻辑字节数 index_bytes、已删除页数和孤立对象数。失败记录 collection_aborted。嵌入式管理脚本可在持有租约的同一个 Cluster 实例调用 `collect()` 预览，`collect(dry_run=False)` 执行。禁止自行构造领导者令牌。

从最早保留版本验证到当前头，核验清单、日志摘要与页引用表，取所有保留版本的页集合。每次读取至多 512 个键，每批最多删除 48 个无引用页或孤立版本的 WAL、私有清单块。只清理符合命名规则的对象。每批同时核对领导者、提交头和待删除对象的修订号。响应不确定时丢弃当前实例，由新主重新扫描。标记集合使用 Python 标准库 sqlite3 在系统临时目录创建独立索引，缓存目标为 2 MiB，禁用映射。gc_index_kib 默认 1048576，最小 8，按 4 KiB 向下取整。初次标记空间不足时不会进入删除阶段，追赶时失败则保留此前已完成的批次。正常退出清理临时目录，强制终止可能留下 scale-mark- 目录。回收时直接把清单页引用写入索引，对 WAL 只保留按文件汇总的元数据。新格式带摘要的分块清单按块解析。旧版无摘要分块清单仍采用整份读取。发布和恢复使用 SQLite 私有临时库存放按文件排列的页摘要及反向位置索引，每份映射缓存目标 1 MiB。更新时可能同时存在两份索引，须预留临时存储空间。gc_index_kib 只限制回收索引。文件元数据、清单块编号和读取批次仍使用内存。运行 `python3 scale/check-meta.py` 可验证跨块解析、损坏拒绝和大数组的 Python 分配峰值，指标不含 SQLite 内部缓存和其他进程。逻辑删除后 etcd 物理占用仍取决于压缩与碎片整理。

本地引擎为提交指针和 WAL 临时文件保留 `.pending-commit-` 加六位字母数字的名称。下次写事务取得独占清理锁后尝试回收崩溃残留。旧版本的通用临时文件不会自动删除。

运行 `python3 scale/check-crash.py target/release/datasystem_team 50 22052` 可在临时库复现 50 轮随机转账。最后一个参数是随机种子。每轮打乱五个进程退出点和一次正常提交的顺序，每次恢复后逐行核对账户和日志。仅模拟进程退出，缓存断电丢失仍需硬件验证。

运行 scale/check-wine.py 时可用 SCALE_SOAK_MAX_BYTES 设置测试库目录的采样字节上限，每十轮和末轮检查。Linux 同时检查压测驱动进程的文件描述符增长。采样不包含两次检查之间的瞬时峰值。

这是同步发布 WAL 页映像的原型。默认每次发布执行内核全库核验。Linux 私有工作目录可在集群配置中选择 `"verify_every": 3`，首次及此后每三次执行一次全量校验。中间轮次仍核验 WAL 和指针，对主数据与重做文件分别匹配设备、文件编号、长度、纳秒修改时间和页校验列表指纹，只跳过已验证且未变的文件。内部 --verify-publication 仅接受可信进程持有的校验记录。保留元数据的静默损坏可能延迟到全检才发现，空闲期间不会定时触发，应独立安排 --verify。网关审计中 checked_bytes、cached_bytes 记录检查和复用的映像字节数。

复制层检查重做文件的设备、文件编号、长度、修改时间和 WAL 页校验列表摘要，匹配时从上一份磁盘索引复制引用，避免再次读取该文件并逐页计算 SHA-256。文件变化或缺少稳定编号时重新计算。默认完整清单仍遍历所有页引用。全部节点升级后可选择 `"shared_maps": true`，每块最多保存 2048 个页摘要，按内容存入 refs/。未变文件只复制块编号列表，reused_vectors 记录复用文件数。新格式仍需解析 WAL、遍历块编号及重建变化文件的引用。恢复和回收会校验引用块，损坏时中止。旧程序无法读取新格式，关闭开关也不会转换历史版本。临时反查索引只保存摘要前 8 字节，命中后比对完整摘要。网关 replicated 审计记录 hashed_pages、skipped_pages 和 map_bytes，分别为复制层重算页数、复用页数和本轮索引逻辑字节数。批量传输每批至多 64 页，候选者每次刷新在新目录构建快照。校验后可分别硬链接未变的主数据和重做文件，无法链接时仍需预留两套副本空间。按网关发布版本重建页映像，尚无逐条 SQL 日志推送或自动路由。传输新页时可续租，长时间 SQL 仍可能失去租约。清单超过 128 KiB 后分块，头记录上限 400000 字节。升级前请停旧版节点，旧版不能读取分块格式。历史记录、孤立页和旧页会占用容量，应监控 etcd 配额。禁用未经协调的外部写入。需独立保存整个一致版本的备份，禁止单独回滚头记录。请勿用于唯一生产副本。手动 CI 通过 check-cluster.py 使用 OpenSSL 临时证书在回环网络运行三个启用双向 TLS 的 etcd 进程，覆盖节点退出、少数派拒绝、旧主隔离和两个独立目录接管，未模拟真实跨机掉电。

### 受限读取与审计

roles.json 可为某个 UID 配置 `{"1003":{"select":{"orders":["id","amount"]}}}`。该用户接受形如 `{"table":"orders","columns":["id"]}` 的投影请求。允许附加 limit 和 cursor。只授予 select 时仅允许简单标识符，拒绝原始 SQL、表达式及写入。网关根据 SO_PEERCRED 从受信任策略文件读取权限，Rust 请求引擎通过 --request-scoped 校验列并绑定行条件。该入口面向可信宿主，不能允许客户端自行传入策略。还可指定 `{"select":{"orders":{"columns":["id","amount"],"where":{"shop":7}}}}` 作为 UID 对应策略。服务端将非空 where 中的等值条件按 AND 组合并绑定参数，客户端不能更改条件。原 reader 和 writer 仍拥有全库相应权限，文件直连不会经过策略。

启用 --audit-key 前单独归档旧的未签名日志，使用新的日志路径所在状态目录或空日志。密钥至少 32 个随机字节，仅服务账户可读写，按节点分开保存。每条记录使用 HMAC-SHA256 关联上一条标签，启动时逐条复核，修改、插入或重排导致验证失败。请把最新标签和记录数定期保存在独立受信任的位置。单靠本地链无法发现整段尾部丢失、旧日志回滚或持钥者改写。日志只覆盖网关事件，未覆盖直连操作。

### Linux 求解资源隔离

```sh
python3 scale/isolated-solver.py --memory-mib 256 --cpu-seconds 300 --cores 1 --file-mib 512 -- --solve-quota costs.u32 64 checkpoints 2
```

同一服务账户可统一设置 `--pool /private/scale-slots --slots 2 --wall-seconds 600`。采用本地文件锁限制同时运行的进程数，满载退出码为 75。所有启动者须使用同一私有目录和名额数。默认实际时间上限 600 秒，超时进程退出后锁自动释放。独立进程降低调度优先级并设置 CPU 亲和性、虚拟地址空间、CPU 时间和单文件大小上限。多个任务仍会竞争磁盘和内存，单文件限制不等同于总磁盘配额。check-isolation.py 在临时数据库限制写文件大小，检查失败后提交清单不变、恢复后旧数据可读，并在千万行求解期间发起普通写入。该检查未覆盖物理掉电、设备缓存失效或真实磁盘坏块。

### 真实零售数据差分测试

数据来源为 Chen, D. (2015). [Online Retail](https://doi.org/10.24432/C5BW33). UCI Machine Learning Repository，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 使用。请在仓库根目录构建 release，使用安装了 openpyxl 的 Python 3 环境。

```sh
curl -fL https://archive.ics.uci.edu/static/public/352/online+retail.zip -o target/uci-retail.zip
python scale/check-retail.py
```

脚本校验原始压缩包的 SHA-256，读取全部 541909 条记录，增加行号、拆分国家维表、单价按万分之一英镑存为整数。保留重复行与负数量，缺失客户编号和描述在 CSV 中按空字符串处理，未测试 SQL NULL 语义。SQLite 和 Scale 读取同一份转换后的 CSV，核对汇总、商品排行、含标点文本、重复明细、跨表分组和建索引前后的偏斜键查询，再运行物理校验与恢复检查。数据库和转换文件位于临时目录。原始压缩包仅在本地 target 中保留，不随仓库分发。

### 真实数据集群演练

另使用 Fanaee-T, H. (2013). [Bike Sharing](https://doi.org/10.24432/C5W894). UCI Machine Learning Repository，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 使用。将小时数据按天分组，逐日对照数据集提供的日汇总。先按上节放好零售 ZIP，准备 Linux release 程序、etcd 3.5 和 openpyxl，在仓库根目录运行以下命令。转换目录请使用新路径。

```sh
curl -fL https://archive.ics.uci.edu/static/public/275/bike+sharing+dataset.zip -o target/uci-bike.zip
python3 -c "import runpy,pathlib;p=pathlib.Path('target/scale-real-ha');p.mkdir();runpy.run_path('scale/check-retail.py')['prepare'](p)"
python3 scale/check-cluster.py target/release/datasystem_team "$(command -v etcd)" target/scale-real-ha
```

一次 WSL 三节点回环实测使用 541909 条零售记录和 17379 条小时记录，核对 731 天。初次上传 24294 页，清单分为 16 块。添加 5 条日汇总并损坏一个缓存页后，刷新复用 24294 页，拉取 7 页。另在重做副本修复后强制退出，再次恢复并核验零售汇总。该测试使用隔离临时目录，不覆盖真实跨机延迟、主机掉电或持续多日的负载。

### Linux 候选服务部署检查

[systemd 模板](scale/scale-gateway.service) 适用于已配置专用 scale 账户的独立 Linux 主机。每台机器应有各自的工作目录、审计密钥和服务状态目录。假定仓库和 release 引擎位于 /opt/scale，服务配置和密钥位于 /etc/scale。先按上文设置 /var/lib/scale-state、roles.json 和组权限。以 root 所有、0644 安装单元文件，不要把工作目录或密钥赋予客户端。服务由 systemd 管理 /var/lib/scale-work。以服务账户从仓库根目录执行下列只读检查，两个目录参数使用已存在的私有目录。

```sh
python3 scale/gateway.py /var/lib/scale-state /var/lib/scale-state unused --cluster /etc/scale/cluster.json --preflight
```

逐地址执行线性一致读取，要求至少三个不同成员且集群 ID 一致。多台机器的输出应对应相同的集群。此检查不判断物理主机是否独立，不检测磁盘供电。初次建库仅执行一次 --bootstrap。模板不会自动初始化空库。升级时先停止旧候选者，旧版本不会发布后继链。若在线候选者因历史断链退出，检查集群完整性并核对已确认版本，再从最新快照重新启动。请监控 etcd 存储余量、候选者追赶进度和服务重启情况。

普通打开会检查重做副本是否缺失或长度异常，并尝试从可校验的页面重建。等长损坏仍应定期使用 --verify 检测。切勿仅凭恢复测试推断真实断电安全。

### 受限查询与求解进程

银行营销样本来自 Moro, S., Rita, P., & Cortez, P. (2014). [Bank Marketing](https://doi.org/10.24432/C5K306). UCI Machine Learning Repository，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 使用。脚本选取 bank-additional-full.csv 的职业、联系渠道、通话时长、联系次数和结果，增加行号。按职业核对计数、时长和受限分页查询，检查拒绝未授权请求与跨策略续读。

```sh
curl -fL https://archive.ics.uci.edu/static/public/222/bank+marketing.zip -o target/uci-bank.zip
python3 scale/check-bank.py target/release/datasystem_team
```

Linux 求解启动器的 --reserve-cores N 将当前允许列表的前 N 个逻辑 CPU 排除在求解进程亲和性之外。多个槽位按 --cores 错开，空间不足时可重叠。--open-files 默认上限 256，仍遵守更低的系统限制。上述设置不禁止其他进程使用这些 CPU。

### 受限单行更新

可在受信任的 roles.json 中为用户单独配置 update，建议使用主键作为 key。以下策略只允许修改门店 7 的订单金额。

```json
{"1003":{"update":{"orders":{"key":"id","columns":["amount"],"where":{"shop":7}}}}}
```

客户端请求示例为 `{"table":"orders","key":42,"changes":{"amount":1900}}`。Rust 引擎将键值和固定条件绑定到同一条 UPDATE，禁止修改键和过滤列。没有匹配行或命中多行时丢弃整个暂存事务。该入口不允许插入、删除或直接执行 SQL。控制数据库目录权限，避免直接访问绕过网关。检查银行数据时还会在临时库验证越权拒绝、多行回滚和合法单行更新。

### 求解池内存预算

内核受限更新规则可增加 `"allowed_values":{"duration":[262,263]}`。非空映射仅允许列出的列和值，整数与字符串严格区分，仍需同时满足原有的列、行和单行键限制。省略或空映射沿用原有权限，禁止某列所有值应将该列设为空数组。

葡萄酒并发测试 check-wine.py 每 10 轮采样数据库文件逻辑字节总量，报告采样峰值。写入时延含子进程启动，P99 用以 2 为底的直方图区间上界表示，最大值按微秒记录。

用电求解测试采用 Hebrail 与 Berard 的 [Individual Household Electric Power Consumption](https://doi.org/10.24432/C58K54)，UCI，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 使用。剔除缺测分钟后把有功功率由千瓦转为整数瓦。独立核对 4096 个最低值和并列行号，再验证线程数变化后检查点复用。96 MiB 地址空间限制只应用于求解子进程。

```sh
curl -fL 'https://archive.ics.uci.edu/static/public/235/individual+household+electric+power+consumption.zip' -o target/uci-power.zip
python3 scale/check-power.py target/release/datasystem_team target/uci-power.zip
```

Linux 求解池目录可放置正整数文件 `max-slots` 和 `max-cores`，分别限制启动器可用槽位数和单个进程可用逻辑 CPU 数。降低上限不会终止已启动任务。启动器将进程核心转储上限置零。

在所有求解启动器共用的私有 --pool 目录中放置名为 memory-mib 的纯文本文件，写入正整数即可限制同时运行的任务申报的地址空间总额。并发启动者在锁内核算已占用额度，超额返回 75。退出、崩溃或超时后，系统释放槽位锁及相应额度。所有任务应使用同一版本启动器和池路径。此预算不计文件缓存及其他进程的消耗，仍需单独监控主机压力。

### 真实样本驱动的争用测试

数据来源为 Cortez 等 (2009) [Wine Quality](https://doi.org/10.24432/C56S3T)，UCI Machine Learning Repository，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。脚本将 6497 个红白葡萄酒样本的计数、质量评分与百分之一单位的 pH 值分成八组。每轮 8 个写进程更新同一条汇总记录，4 个读进程各查 20 次。逐轮核对最终汇总，每十轮执行物理校验和恢复检查。重复轮数表示争用次数，不代表新增样本数。

```sh
curl -fL https://archive.ics.uci.edu/static/public/186/wine+quality.zip -o target/uci-wine.zip
python3 scale/check-wine.py target/release/datasystem_team 10000
python3 scale/check-wine.py target/release/datasystem_team 10000 25 50 4
```

第二条命令每 25 轮额外启动一个故障写进程，在重做页写完和提交发布前交替退出。每 50 轮并发执行一次物理备份，核验文件并读取备份中的汇总，确认其符合该轮的合法快照。最后一个参数 4 表示每四次备份额外复制一份到隔离目录，交替截断主数据或重做副本中的表结构文件，在修复途中强制退出，再次恢复后逐字节和逐查询核对。间隔参数省略或传 0 表示停用对应任务。每次读到的汇总必须与本轮八组写入的某个子集完全相符。所有并发任务退出后再执行一次单写事务，检查临时文件残留、最终余额和物理完整性。每 500 轮和结束时输出区间写入速率、区间与累计写入 P99 上界，避免累计指标掩盖短时退化。速率包含读取、备份和校验耗时。手动触发兼容性工作流时 Linux 会运行此项测试。

物理恢复现在对短读和已识别的介质 I/O 错误尝试使用另一副本，重建结果同步并回读核验后才替换。权限不足等错误仍会向调用者报告。进程退出、错误分类和文件损坏测试无法替代真实断电演练。
