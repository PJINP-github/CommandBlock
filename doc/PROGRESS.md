# Progress

## v0.1 极简输入框

状态：已通过。

### 范围

- 单 crate `command_block`。
- 无边框、置顶、不进任务栏、屏幕正中，只有一个输入框。
- 热键：`Ctrl+Alt+Z` 显示，`Ctrl+Alt+X` 隐藏。
- `Esc` 或关闭窗口：隐藏进程，不退出。
- 失焦 150ms 后隐藏。
- `Enter`：日志输出 `placeholder execute: ...`。
- 渲染：`eframe` glow。

## v0.2 前后端进程分离

状态：已通过。

### 范围

- 两个程序：`cb-frontend`、`cb-backend`。`cargo run` 启动前端。
- 前端拉起并保持 2 个后端。各自有独立套接字。消息仍是带版本号的长度前缀 JSON。
- 新查询轮流转发。正在处理的查询不会被换后端打断。
- 重新编译 `cb-backend` 后，前端发现文件变化，拉起新进程，旧进程把当前查询做完再退出。
- 查询有 30ms 防抖。响应 id 对不上就丢弃。
- 界面只有一个输入框。后端仍返回固定目录，但不在窗口里画出候选。
- 后端查询在独立线程，不占用 UI 线程。

### 编译

```text
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

18 个测试通过，clippy 无警告。

### 请你手动看的项

1. 如果任务管理器里还有以前的 `command_block`，先结束它。那是旧的单程序。
2. `cargo run`。终端出现两条 `role=backend`，各有一个 pid。窗口在屏幕正中，只有一个输入框。
3. 能输入中文。`Enter` 后终端有 `placeholder execute`，窗口仍只有输入框。
4. 结束其中一个后端 pid：`Stop-Process -Id <pid>`。终端里再出现一个新的 backend pid，输入框仍可输入。
5. 前端保持运行，另开终端执行 `cargo build --bin cb-backend`。随后输入一次。终端应出现 `backend exe changed`，旧 pid 退出，新 pid 接上。
6. `Esc`、`Ctrl+Alt+X` 仍隐藏。`Ctrl+Alt+Z` 再显示。
7. 终端对前端按 `Ctrl+C` 后，后端可能短暂还在。下次 `cargo run` 会关掉上一轮留下的后端。

## v0.3 固定线程池与常驻状态

状态：已编译，等待手动验收。认可前不开始 v0.4。

### 范围

- 每个后端进程有一份固定线程池。默认 `min(4, CPU)`，可用 `CB_WORKERS` 改成 1 到 64。
- 进程活着期间持有一份状态：索引标记 `empty`、空动作表、查询缓存、配置。同一次查询不重建。
- 同一连接上来了更新的查询，旧查询标记取消。查询超过 500ms 返回空结果和「查询超时」。
- 空闲不退出。`Shutdown` 或控制台信号时写下版本、运行时长、索引状态、线程数。日志不打印文件路径。
- `Health` 包含版本、运行时长、索引状态、线程数。
- 平时窗口仍只有一个输入框。异常时输入框下方多一行小字。不画候选。

### 编译

```text
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo clippy --bin cb-backend --no-default-features -- -D warnings
```

24 个测试通过，clippy 无警告。

### 请你手动看的项

1. 任务管理器里如果还有以前的 `command_block`，先结束它。
2. `cargo run`。终端有两条 `role=backend`，并有 `warm`、`threads`、`index=empty`。窗口在屏幕正中，只有一个输入框。
3. 输入中文。`Enter` 后终端有 `placeholder execute`，输入框随即隐藏。正常时输入框下面没有第二行。
4. 看线程数，打几次字再看一次，数字应保持不变：
   `Get-Process cb-backend | Select-Object Id, @{n='threads';e={$_.Threads.Count}}`
5. 结束其中一个后端 pid。终端里再出现一个新的 backend pid，输入框仍可输入。
6. 前端保持运行，另开终端执行 `cargo build --bin cb-backend`。随后输入一次。终端应出现 `backend exe changed`。
7. 把两个 `cb-backend` 都结束。窗口下方会短暂出现一行小字，新后端接上后这行消失。
8. 前端放着约 10 分钟。两个后端仍在，线程数没有明显变多。
9. `Esc`、`Ctrl+Alt+X` 仍隐藏。`Ctrl+Alt+Z` 再显示，输入框里上一次的文字已清空。

### 未做

- 真实动作、文件索引、语音。这些属于 v0.4 及以后。
- 「查询超时」这行字由自动测试覆盖。当前目录查询很快，手动打字看不到它。
