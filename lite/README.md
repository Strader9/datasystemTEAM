# DataSystem Lite · 考核版

独立 Rust 项目，使用 sqlparser-rs 解析 SQL，存储和查询执行由本目录的三个 Rust 文件实现。无需安装数据库服务。与 Scale 的数据文件不兼容，禁止把两个版本指向同一数据目录。

## 开始演示

Windows 成品包解压后双击 `demo.cmd`，无需 Rust 或 Node。图形工作台双击 `start.cmd`，需要 Node.js 18 以上。命令行演示和工作台都使用临时库，每次重启会重新生成两张表。关闭工作台服务请在启动窗口按 Ctrl+C。浏览器刷新不会重置数据。

从源码构建时，在本目录运行以下命令。

```powershell
cargo test --locked
cargo build --release --locked
.\demo.cmd
.\start.cmd
```

需要持久数据时，用独立目录运行。源码构建的程序位于 `target/release`，成品包中位于当前目录。下面第一条命令只在新目录中执行一次。

```powershell
.\datasystem_lite.exe .\course-db demo.sql
'SELECT COUNT(*) FROM orders;' | .\datasystem_lite.exe .\course-db
```

## 四分钟答辩路线

1. **0:00–0:40** 打开 `demo.sql`，说明两张表和三次订单批量插入。展示 `src/main.rs` 的 `run`，由 GenericDialect 和 Parser 生成 AST，按语句类型分派。
2. **0:40–1:25** 打开工作台，点击「全表扫描」。核对 6 行订单、3/3 页。解释 `src/storage.rs` 的 `flush`，每页 4096 字节，前 4 字节为 CRC32，后 2 字节为有效长度，再接连续 JSON 行。表尾单独存列定义、页范围和目录校验信息。
3. **1:25–2:10** 点击「分散查找」。首列整数范围分别为 103–404、519–812、2407–3091，目标 103、2407 跳过中间页。实际读 2 页、解码 4 行，再由 Filter 精确选中 2 行。改为 105，说明范围命中不保证行存在。
4. **2:10–3:15** 点击「连接与聚合」。客户和订单按键哈希连接得到 6 行，金额至少 10 的有 3 行，按姓名分为两组。Alice 两笔合计 50，Bob 一笔合计 40。将 10 改成 25 再执行，Alice 只剩一笔 30。
5. **3:15–4:00** 解释测试与边界。演示插入错误类型再统计行数，验证单次写入失败不影响旧表。介绍页剪枝和精确过滤的区别。

## 五处建议重点阅读的代码

| 入口 | 需要能解释的问题 |
|---|---|
| main.rs 的 run | 为什么不按空格拆 SQL，表名和类型如何校验 |
| storage.rs 的 insert / publish | 如何复制旧页、打包新页，再替换单表文件 |
| storage.rs 的 scan | 页范围剪枝、校验和与精确匹配各负责什么 |
| query.rs 的 column / join | 同名列如何消歧，哈希桶为何保存多行 |
| query.rs 的 execute | WHERE 为何先于 GROUP BY，COUNT 与 SUM 如何得到 |

## 范围

支持普通 CREATE TABLE、整行 INSERT VALUES、INT/TEXT、单列比较或 IN、投影、等值 INNER JOIN、GROUP BY、COUNT(*)、SUM(整数列)。列名不区分大小写。GUI 一次一条 SQL，最多展示 500 行。命令行脚本逐条生效。没有 UPDATE、DELETE、跨语句事务、WAL、外排序和通用 B+ 树。每次插入复制旧数据页，查询与聚合在内存完成。适用于小数据讲解。测试见 tests/smoke.rs。

课程报告、演示视频及登记表另行准备。若选 Lite 参加考核，设计文档应仅描述本版本实现。
