# Scale 平台与集成

## 本轮验证范围

| 环境 | 已执行的验证 |
| --- | --- |
| Windows x86-64 | 原生 Rust 回归、嵌入接口、工作台和终端 |
| Ubuntu x86-64（WSL） | 运行 musl 静态 CLI，读写 Windows 创建的库，检查回滚、索引、恢复、独立求解，GCC 链接 GNU 静态库并执行 C 示例 |
| WebKit、Chromium、Firefox | 375×667、390×844、820×1180、1024×768 触控视口，建表写入、刷新后查询和页面宽度检查。Chromium 还测试了断网重载 |
| iOS ARM64、iOS 模拟器 ARM64 和 x86-64 | 构建静态库，待 Xcode 链接及真机验证 |
| Android ARM64 | 构建静态库，待 NDK 链接和真机验证 |
| Linux ARM64 musl、ARMv7、LoongArch64、PowerPC64、RISC-V 64 | QEMU 用户态跨架构读写，待目标设备验证 |
| macOS ARM64 和 x86-64、Windows ARM64 和 x86、Linux s390x、FreeBSD x86-64 | Rust 目标编译检查，未验证最终链接和运行 |

范围限于 Scale。各系统的锁、原子文件替换和持久化语义可能不同。跨系统测试为依次关闭和打开同一目录，不支持据此推断跨系统同时写入安全。裸机、无标准库目标和任意网络文件系统未覆盖。

## 原生桌面与无桌面环境

使用支持 Rust 2024 的近期 stable 和 Node.js 24。命令行引擎本身不依赖 Node。

```sh
cargo build --locked --release
node gui/server.mjs
node gui/server.mjs --no-open
```

二选一启动工作台。服务只监听 127.0.0.1。Windows、macOS、带图形会话的 Linux 会尝试打开默认浏览器，其他环境可复制打印的网址。可设置 `DATASYSTEM_ENGINE` 指定可执行文件，`DATASYSTEM_DATA` 指定可写默认目录，`DATASYSTEM_GUI_PORT` 指定端口。自定义 Cargo 输出目录可通过 `CARGO_TARGET_DIR` 传递。

## iPhone、iPad 和其他浏览器

```sh
rustup target add wasm32-wasip1
cargo build --release --locked --target wasm32-wasip1
node browser/build.mjs
node browser/serve.mjs
```

本机访问 http://127.0.0.1:8765/ 。让手机访问时将 `dist/` 内容放在同一 HTTPS 静态站点目录，保留 vendor 子目录。JS 模块使用 JavaScript MIME 类型，WASM 用 application/wasm。iPhone 和 iPad 可用 Safari 打开并选择分享菜单中的添加到主屏幕。首次加载需联网。系统可能清理网站数据，浏览器、主屏幕应用、不同域名和端口可能使用独立存储，重要数据请另行备份。

浏览器需要 WebAssembly、模块 Worker 和 IndexedDB。网页数据保存在本机浏览器，不与原生文件库自动同步。网页不提供原生大文件分区求解命令。移动端内存及存储配额依设备和环境而异。

## Swift 和原生 App

在装有 Xcode 和 Rust 的 macOS 上运行 `sh native/apple/build.sh`。脚本生成真机和通用模拟器的 ScaleCore.xcframework，并通过 Swift 链接检查。将产物和 `ScaleDatabase.swift` 加入 App target，静态库选 Do Not Embed。使用 App 沙盒内的可写目录，在后台队列执行调用。

```swift
let root = try FileManager.default.url(for: .applicationSupportDirectory,
    in: .userDomainMask, appropriateFor: nil, create: true)
let db = try ScaleDatabase(directory: root.appendingPathComponent("Scale"))
try db.execute("CREATE TABLE items(id INT PRIMARY KEY, name TEXT)")
try db.execute("INSERT INTO items VALUES(1,'苹果')")
let result = try db.execute("SELECT * FROM items")
```

示例建表仅在新库执行一次。单独使用预编译库时按平台和 CPU 选择对应的 libdatasystem_team.a，不能混用真机和模拟器 ARM64。将 include 目录加入 Swift Import Paths 和 Header Search Paths，链接静态库并加入 Swift 文件。

### C ABI 和 Android

```sh
rustup target add aarch64-linux-android
cargo rustc --locked --release --lib --features embedded --target aarch64-linux-android --crate-type staticlib
```

NDK 可从 C/C++ 引用 `native/include/Scale.h`，并链接同架构的静态库。Kotlin 或 Java 应用还需要宿主 JNI 接口。桌面平台可省略 --target 和对应参数构建本机静态库。见 [C 示例](native/smoke.c)。

`scale_sql(directory, sql)` 接受两个以 NUL 结尾的 UTF-8 字符串，每次执行一条 CREATE TABLE、CREATE INDEX、INSERT、UPDATE、DELETE 或 SELECT。调用者使用 `scale_free` 释放返回的 JSON 字符串。成功时读取 result，失败时读取 error。查询返回列名、字符串形式的前 500 行、总行数和 truncated 标志。此接口不保留跨调用事务，不接收外部不可信的数据库路径。

`scale_batch` 对应 Swift 的 `batch`，支持多条 INSERT、UPDATE 和 DELETE 在同一次调用中提交。每条语句执行后检查约束，失败时不发布整批修改。不要在其中加入 BEGIN、COMMIT、DDL 或 SELECT。提交阶段遇到 I/O 错误时，先核对数据库状态再决定是否重试。

`scale_page` 对应 Swift 的 `page`，接收一条 SELECT、从 0 起算的偏移量和 1 至 500 的页大小。JSON 保留整数、文本和查询结果的空值类型，包括外连接的缺失值。写入时仍不支持直接使用 NULL 字面量。分页会完整执行查询以统计总行数，限额只约束返回行数。不同调用各读一次快照，数据变动时不能保证跨页一致，请使用确定性的 ORDER BY。

```swift
try db.batch("INSERT INTO items VALUES(2,'梨'); UPDATE items SET name='青苹果' WHERE id=1")
let first = try db.page("SELECT * FROM items ORDER BY id", offset: 0, limit: 50)
```

## 自动验证

[兼容性工作流](.github/workflows/scale.yml) 包含 Linux、macOS、Windows、iOS、Android、WebAssembly 和其他目标的分级检查。运行浏览器测试需要 Playwright 及对应浏览器。先生成 dist，再运行 `node browser/mobile.cjs webkit`，也可将 webkit 替换成 chromium 或 firefox。已安装 Chrome 时可设置 `SCALE_CHROMIUM_CHANNEL=chrome`。触控视口模拟不能覆盖真机键盘、后台回收和系统安装行为。

## 参数绑定和恢复读取

原生命令 `datasystem_team --request DIRECTORY` 从标准输入读取一个 UTF-8 JSON 对象。请求支持单条 SELECT、INSERT、UPDATE 或 DELETE。用问号绑定值，类型为有符号 64 位整数或文本。表名、列名和 SQL 结构由调用者提供。字符串和注释内的问号不参与绑定，不支持编号占位符、浮点数、布尔值和 NULL 参数。

```json
{"sql":"SELECT id,name FROM items WHERE id>? ORDER BY id","params":[0],"limit":50,"row_bytes":65536}
```

查询返回 columns、rows、total、generation、next_offset 和 row_bytes。行预算按每一行 JSON 数组的 UTF-8 长度相加，不包括列名、外层封装、行间分隔符和计算开销。limit 范围为 1 至 500，row_bytes 范围为 2 至 16777216。首行超出预算时报错。每页仍执行整个查询以获得 total。

处理完一页后，保存 generation 与 next_offset。下次使用同一数据库、SQL、参数和稳定唯一的排序，将上页的 next_offset 作为 offset 并传回 generation。next_offset 为 null 表示完成。数据库版本变化会返回 40001，需重新读取。旧版 offset 与 generation 组合只校验数据库变更。新应用建议使用下文的 cursor。此机制不保留活动事务，也不会重放写入。

- C 调用 `scale_request(directory, request_json)`，结果仍由 `scale_free` 释放。C++17 可用 [Scale.hpp](native/include/Scale.hpp) 的 `scale::Database::request`，它负责参数编码与释放，返回包含 ok 字段的 JSON 文本。
- Swift 调用 `try db.request("SELECT name FROM items WHERE id=?", params: [1])`。分批读取时保存下一页偏移和数据库版本，应用恢复后传给 offset 和 generation。
- Python 使用 [scale.py](native/python/scale.py) 和标准库 ctypes。运行 `cargo rustc --locked --features embedded --lib --crate-type cdylib` 后可执行 `python native/python/test_scale.py`。pages 迭代器每次返回一页和可序列化的下一页位置。

```python
from scale import Database

db = Database(library_path, database_path)
sql = "SELECT id,name FROM items WHERE id>? ORDER BY id"
for page, checkpoint in db.pages(sql, [0], limit=50):
    print(page["rows"])
    # 处理成功后保存 checkpoint。重新打开时传给 pages 的 checkpoint 参数。
```

## 嵌入式资源与环境检测

运行 `datasystem_team --capabilities` 获取操作系统、Linux 发行版 ID、处理器、位宽、字节序、并行度和资源配置。附加一个已有目录后程序在其中创建临时子目录，测试文件同步、独占锁冲突、硬链接和替换，再清理子目录。调用者需检查 filesystem 内的 error 和各项结果。一次探测不能证明断电持久性或分布式锁语义。

32 位、iOS、Android 和检测到小内存的 Linux 环境默认启用 compact。其他环境可设置 `DATASYSTEM_PROFILE=compact`，显式设置 standard 恢复标准阈值。各算子的独立环境变量优先。

| 默认阈值 | standard | compact |
| --- | ---: | ---: |
| 排序行数、活动组数、求解状态数（各自） | 100000 | 2048 |
| 连接预算 | 64 MiB | 4 MiB |
| 索引每批键数 | 262144 | 8192 |
| 求解候选坐标数 | 500000 | 32768 |
| 参数查询默认行数 | 500 | 64 |
| 参数查询默认行数据预算 | 4 MiB | 256 KiB |

这些阈值不能限制进程总内存，降低阈值可能增加临时文件写入。在浏览器中，切到后台时会记住所选库名，并在没有待处理请求和终端会话时释放 Worker。重新查询时从 IndexedDB 读取已提交数据。系统强制回收页面后，未提交事务和未保存的编辑内容可能丢失。

## 跨架构数据文件测试

[跨架构用例](scale/check-architectures.py) 在 Ubuntu x86-64 上按顺序运行原生和 QEMU 用户态程序，共用临时数据库。顺序为 x86-64、LoongArch64、ARMv7、PowerPC64、RISC-V 64、ARM64，再回到 x86-64。用例覆盖小端、PowerPC64 大端、32 位 ARM、中文路径、64 位整数、索引查询、事务回滚和恢复。各进程依次退出后再交接文件。可通过 QEMU_DIR 指定模拟器目录，构建参数见兼容性工作流的 interchange 任务。

龙架构验证使用模拟 CPU 和 Ubuntu 文件系统。统信 UOS、银河麒麟、openEuler 等发行版需要分别验证部署环境，尤其是目标目录的写入、锁和替换能力。

## Java、Kotlin、C# 与 Swift

这些调用使用同一个原生动态库和 UTF-8 JSON 接口。构建调试用动态库可运行 `cargo rustc --locked --features embedded --lib --crate-type cdylib`。Windows 输出为 target/debug/datasystem_team.dll，Linux 为 libdatasystem_team.so，macOS 为 libdatasystem_team.dylib。调用者与动态库必须使用相同架构，库路径应由宿主应用控制。

### JVM

[Java 类](native/jvm/ScaleDatabase.java) 使用 JNA 和 Gson。依赖版本见 [Maven 测试配置](native/jvm/pom.xml)。将类放入 scale 包，构造时提供动态库绝对路径和数据库目录。execute 接受单条 SQL，batch 接受原子 DML 脚本，request 支持参数绑定，page 支持续读。参数可使用 String、Byte、Short、Integer 或 Long。64 位主键请用 getAsLong，避免转换为浮点数。

```java
ScaleDatabase db = new ScaleDatabase(library, directory);
JsonObject p = db.page("SELECT id,name FROM items WHERE id>? ORDER BY id",
                       null, 64, 262144, 0L);
```

[Kotlin 扩展](native/jvm/Pages.kt) 按需拉取页面。resume 取上次成功处理后保存的 nextCursor，首次传 null。接到 null 的下一页标记表示完成，宿主应单独记录完成状态。Android 上请在后台线程运行，并自行提供目标 ABI 的原生库及 JNA 运行时。当前验证使用桌面 JVM。

```kotlin
val db = ScaleDatabase(library, directory)
val sql = "SELECT id,name FROM items WHERE id>? ORDER BY id"
for (page in db.pages(sql, listOf(0L), resume = savedCursor)) {
    consume(page.result)
    saveProgress(page.nextCursor)
}
```

### .NET

[C# 接口](native/dotnet/ScaleDatabase.cs) 通过 P/Invoke 调用原生库，返回独立的 JsonElement。将库放在受信任的应用加载路径，或按 [调用示例](native/dotnet/Smoke.cs) 注册解析器。支持字符串和有符号整数参数。Execute 和 Batch 使用 SQL 文本，Request、Page 使用绑定参数。

```csharp
var db = new DataSystem.Scale.Database(directory);
var page = db.Page("SELECT id,name FROM items WHERE id>? ORDER BY id",
                   new object[] { 0L }, cursor: savedCursor);
```

[跨语言回归](native/check-managed.py) 使用独立进程，让 Java 写入，Kotlin 接续 Java，C# 接续 Kotlin。需要 JDK 17、含 Kotlin 编译器和依赖的 SCALE_JVM_CP 类路径、支持 --artifacts-path 的 .NET SDK 和 Python 3。参数为原生动态库路径，命令见兼容性工作流。

### iOS 原生恢复

Swift 的 consumePage 每次只交付一页。回调成功后才将下一页标记或完成状态原子写入指定文件，iOS 使用首次解锁后可访问的文件保护选项。调用者在应用进入后台前停止发起新页，恢复后用相同路径继续。每个作业要有独立的检查点文件，放在 App 私有可写目录，避免与数据库文件重叠。只允许一个消费者更新该文件。回调已完成而进度尚未发布时如进程退出，该页可能重放，处理逻辑应可重复执行。

```swift
let more = try db.consumePage("SELECT id,name FROM items ORDER BY id",
                              checkpoint: progressURL, limit: 32) { rows in
    try processRows(rows)
}
```

使用 macOS、Xcode 和已安装的 iPhone 模拟器运行 `sh native/apple/test-simulator.sh`。脚本编译测试程序，检查回调中断、重开数据库、继续读取和已完成任务。当前 Windows 环境没有 Xcode，本地只完成了 iOS Rust 目标检查和脚本语法检查。

## 续读和内存控制

参数查询返回的 cursor 可直接传给下次请求。续读时保持 SQL、参数、数据库目录及确定性排序一致，可以调整每页大小。cursor 不与非零 offset 或 generation 同时使用。它校验 SQL、参数、位置和数据库版本，CRC 仅用于发现误用或损坏，不具有身份认证功能。版本变更返回 40001。原有 offset 和 generation 继续可用。

单次请求可传 `"compact":true`，只影响当前线程的本次调用，结束后恢复原设置。先按 JSON 转义规则测量实际字节数，再复制能装入页内的数据。行预算不限制引擎执行、宿主对象、SQL 解析或进程总内存。

Linux 首次检测时读取 /proc/meminfo 和 /sys/fs/cgroup/memory.max，采用可用的较小值作为 memory_hint_bytes。检测值不超过 512 MiB 时自动选择 compact，显式 DATASYSTEM_PROFILE 优先。此值在进程内缓存，不代表剩余内存。嵌套 cgroup 未必在这个路径公开真实上限。C 接口 scale_capabilities、Java 和 Swift 的 capabilities 及 .NET 的 Capabilities 可读取探测结果。

[Linux 环境测试](scale/check-linux-profile.py) 用 QEMU 的路径前缀模拟 UOS、麒麟、openEuler、Deepin 和 openKylin 的 os-release 文件，以及 128 MiB 容器上限、物理内存边界及手动覆盖。它验证检测路径和低内存 SQL 行为，未启动这些发行版，也未施加物理内存硬限制。

[Linux 受限内存测试](scale/check-linux-memory.py) 对每个 x86-64 musl 数据库子进程设置 128 MiB 虚拟地址空间上限，检查 compact 模式下 5 万行导入、索引、聚合、跨进程续读和恢复，并单独报告峰值常驻内存。
