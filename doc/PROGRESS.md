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

状态：已通过。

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

- 真实动作、文件索引、语音。这些属于 v0.5 及以后。
- 「查询超时」这行字由自动测试覆盖。当前目录查询很快，手动打字看不到它。

## v0.4 多模态响应与快捷方式

状态：已通过。

### 范围

- 配置在 `data/setting/config.yaml`。后端启动时读取。`CB_CONFIG` 可改路径。缺失或无法解析时用内置域，不崩溃。
- 缓存在 `data/temp/`：状态 json、后端副本、工人登记、短日志。
- 输入 `/panel` 打开居中小窗口，有标题栏，Alt+F4 只关掉这个窗口。显示前端版本、后端版本、后端个数和几行短日志。
- 域：`f:` 文件，`d:` 文件夹，`a:` 应用，`m:` 动作，`u:` URL，`t:` 文本。`p:` 和 `x:` 只提示「预留模式，尚未实现」。
- 解析顺序：别名、快捷方式、直接路径、动作。别名最多跳 4 次。指向自己的别名继续往后解析。
- `Enter` 执行当前输入。成功则隐藏。失败则留下输入框，光标仍在框内，右侧最多 10 个字。普通文字不打开程序，只隐藏。
- 不画候选列表。协议仍是 1。索引状态仍是 `empty`。
- 动作定义是空列表。`m:` 返回「动作尚未实现」。配置禁止 shell 时，shell 动作被拒绝。
- 日志只记结果种类，例如 `open_file`，不记路径。

### 编译

```text
cargo test --all-targets -- --test-threads=1
cargo clippy --all-targets -- -D warnings
cargo clippy --bin cb-backend --no-default-features -- -D warnings
```

35 个测试通过（库 30，前端 5），clippy 无警告。

### 请你手动看的项

1. 任务管理器里如果还有以前的 `command_block`，先结束它。运行 `doc\Scripts\run_windows.bat`，或在仓库根目录 `cargo run`。窗口只有一个输入框。
2. 把 `data\setting\config.yaml` 里某个文件夹别名改成真实目录。输入 `d:` 加这个别名，按回车。资源管理器打开该目录，输入框隐藏。终端有 `executed`，没有完整路径。
3. 输入 `f:C:\一个不存在的路径`，按回车。输入框不隐藏，光标还在框里。框的右端有不超过 10 个字的「路径不存在」，下面没有第二行。
4. 输入 `记事本`，按回车。输入框隐藏，不打开记事本。
5. 输入 `z:foo`，按回车。输入框不隐藏，右端是「未知域 foo」，下面没有第二行。
6. 输入 `p:flow`，按回车。右端是「预留模式，尚未实现」，输入框不隐藏。
7. `Ctrl+Alt+Z` 再打开，输入框是空的。
8. 前端保持运行，另开终端执行 `doc\Scripts\run_windows.bat roll`。终端应出现 `backend exe changed`。
9. 输入 `/panel`。屏幕正中出现标题为 `Panel` 的小窗口，没有标题图标。左上是版本和个数，右上是后端线程和状态，左下是分颜色的短日志，右下是打开最多的 3 个和最近的 2 个。点中这个窗口后按 Alt+F4，只关掉它，命令方块进程还在。

### 未做

- Tab 补全、文件索引、语音。这些从 v0.6 起。
- 配置里的示例路径可以不存在。不存在时按第 3 项显示错误，不算解析失败。

## v0.5 子模块 `.rs` 动作

状态：已编译，等待手动验收。认可前不开始 v0.6。

### 范围

- 动作在 `src/actions/`。新动作是一个新文件，再在 `all()` 里加一行。引擎路由不用改。
- `m:copy hello world` 复制文本。`m:open_file`、`m:open_folder`、`m:open_url` 打开对应目标。引号用来包住带空格的参数。
- 找不到的动作返回「未找到动作」。`m:mihomo` 仍然指向不存在的 `open_mihomo`。
- `m:shell` 默认拒绝。要运行必须打开 `allow_shell`、关闭确认，并且命令整段写在 `shell_allow`。日志不记命令内容。
- 动作超过配置的 `timeout_ms`（最多 5 秒）返回「动作超时」，不占死整个后端。查询超时仍是 500 毫秒。
- 版本号 `0.5.0`。协议仍是 1。不实现 Tab、文件索引、WASM 或 Rhai。

### 编译

```text
cargo test --all-targets -- --test-threads=1
cargo clippy --all-targets -- -D warnings
cargo clippy --bin cb-backend --no-default-features -- -D warnings
```

42 个测试通过（库 36，前端 6），clippy 无警告。

### 请你手动看的项

1. 结束旧的 `command_block` 进程后重新运行。`/panel` 里前端和后端版本都是 `0.5.0`。
2. 输入 `m:copy hello world`，按回车。输入框隐藏。剪贴板里是 `hello world`。
3. 输入 `m:open_file C:\一个不存在的路径`，按回车。输入框不隐藏，右端是「路径不存在」开头的字。
4. 输入 `m:shell echo hi`，按回车。输入框不隐藏，右端有「已禁止」。没有命令行窗口。
5. 输入 `m:mihomo`，按回车。右端是「未找到动作」开头的字。
6. 普通文字、`f:`、`d:`、`a:`、`u:`、`t:` 和 `/panel` 仍按 v0.4 的方式工作。
7. `/panel` 四格一样大，日志和统计都完整落在格子里。
8. 先结束旧的命令方块进程再打开。淡色补全不是只认 `mihomo`。冒号后再输入一个字符就会预提示：`d:m` 后面是 `ihomo`，`f:r` 后面是 `eadme`，`a:c` 后面是 `ode`，`m:c` 后面是 `opy`。按 Tab 接受这一段。改成对不上的字母后，淡字消失。只输 `d:` 时还不显示。

### 未做

- Tab 补全、文件索引、语音。这些从 v0.6 起。
- 白名单里的 shell 命令会启动，但默认配置到不了那一步。本阶段没有运行期插件。
