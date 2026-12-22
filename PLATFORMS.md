# Scale 平台与集成

## 本轮验证范围

| 环境 | 已执行的验证 |
| --- | --- |
| Windows x86-64 | 原生 Rust 回归、嵌入接口、工作台和终端 |
| Ubuntu x86-64（WSL） | 运行 musl 静态 CLI，读写 Windows 创建的库，检查回滚、索引、恢复、独立求解，GCC 链接 GNU 静态库并执行 C 示例 |
| WebKit、Chromium、Firefox | 375×667、390×844、820×1180、1024×768 触控视口，建表写入、刷新后查询和页面宽度检查。Chromium 还测试了断网重载 |
| iOS ARM64、iOS 模拟器 ARM64 和 x86-64 | 构建静态库，待 Xcode 链接及真机验证 |
| Android ARM64 | 构建静态库，待 NDK 链接和真机验证 |
| Linux ARM64 musl | 构建静态 CLI 和静态库，待目标设备验证 |
| macOS ARM64 和 x86-64、Windows ARM64 和 x86、Linux ARMv7、RISC-V 64、s390x、FreeBSD x86-64 | Rust 目标编译检查，未验证最终链接和运行 |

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
