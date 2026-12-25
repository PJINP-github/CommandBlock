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

状态：已通过。

### 范围

- 动作在 `src/actions/`。新动作是一个新文件，再在 `all()` 里加一行。引擎路由不用改。
- `m:copy hello world` 复制文本。`m:open_file`、`m:open_folder`、`m:open_url` 打开对应目标。引号用来包住带空格的参数。
- 找不到的动作返回「未找到动作」。`m:mihomo` 仍然指向不存在的 `open_mihomo`。
- `m:shell` 默认拒绝。要运行必须打开 `allow_shell`、关闭确认，并且命令整段写在 `shell_allow`。日志不记命令内容。
- 动作超过配置的 `timeout_ms`（最多 5 秒）返回「动作超时」，不占死整个后端。查询超时仍是 500 毫秒。
- 版本号 `0.5.0`。协议仍是 1。不实现 Tab、文件索引、WASM 或 Rhai。
- 输入 `/setting` 打开配置窗口，可追加文件、文件夹、应用、URL、文本的别名。动作先不写入。`/` 后面的 `panel`、`setting` 也做淡色补全。
- 后端是前端的子进程。每次拉起前读取 `settings.backend.exe`，直接运行该程序。结束前端时子进程一起退出。

### 编译

```text
cargo test --all-targets -- --test-threads=1
cargo clippy --all-targets -- -D warnings
cargo clippy --bin cb-backend --no-default-features -- -D warnings
```

51 个测试通过（库 45，前端 6），clippy 无警告。

### 请你手动看的项

1. 结束旧的 `command_block` 进程后重新运行。输入 `/panel`。前端一格的版本是 `0.5.0`，并有本进程内存。默认只有 1 个后端。
2. 输入 `m:copy hello world`，按回车。输入框隐藏。剪贴板里是 `hello world`。
3. 输入 `m:open_file C:\一个不存在的路径`，按回车。输入框不隐藏，右端是「路径不存在」开头的字。
4. 输入 `m:shell echo hi`，按回车。输入框不隐藏，右端有「已禁止」。没有命令行窗口。
5. 输入 `m:mihomo`，按回车。右端是「未找到动作」开头的字。
6. 普通文字、`f:`、`d:`、`a:`、`u:`、`t:` 和 `/panel` 仍按 v0.4 的方式工作。
7. `/panel` 四格一样大，日志和统计都完整落在格子里。
8. 先结束旧的命令方块进程再打开。淡色补全不是只认 `mihomo`。冒号后再输入一个字符就会预提示：`d:m` 后面是 `ihomo`，`f:r` 后面是 `eadme`，`a:c` 后面是 `ode`，`m:c` 后面是 `opy`。按 Tab 接受这一段。改成对不上的字母后，淡字消失。只输 `d:` 时还不显示。
9. `/panel` 四格仍一样大。单击标题「后端」再开一个，不要找新按钮。列表里可以退出、重启，内存是 MB 且两位小数，旁边是「生效」或「无响应」。日志在格子里居中，长一点的句子可以换行。统计「最多」靠左，标题不换行。全部退出后前端还在，再单击「后端」会再拉起。
10. 输入 `/p` 后面淡色是 `anel`，`/s` 后面是 `etting`。只输入 `/` 时还不显示。输入 `/setting` 打开标题为 Setting 的窗口，Alt+F4 只关掉它。下拉选择文件、文件夹或应用，点「选择」后路径框显示路径，太长只留末尾。填写别名后点确认。重复的别名不写入，别名框变红，框内有错误，焦点回到别名框。动作这一项确认时提示以后再加，不写配置。URL 和文本直接在路径框里输入。
11. `/panel` 四格里不再出现红色的 ScrollArea 或编号冲突。后端列表里的数字和「分配」里的数字是同一个子进程。在 PowerShell 里看这个进程的父进程，就是前端。结束前端后，这些后端也退出。要换后端程序，改 `settings.backend.exe` 指到新的 exe，再在面板里点重启。
12. 输入 `a:l`，淡色字是 `ocalsend`，不是 `ocalsend_app.exe`。输完 `a:localsend` 后，后面不再多出 `_app.exe`。按 Tab 得到的是别名。

### 未做

- 白名单里的 shell 命令会启动，但默认配置到不了那一步。本阶段没有运行期插件。

## v0.6 缺文件警告、索引缓存、日志上限

状态：已通过。

### 范围

- 不扫描磁盘，不监听目录，不做候选列表。普通文字不搜文件。`f:别名` 回车仍打开这个别名。前缀仍是 `f:` 文件、`d:` 文件夹、`a:` 应用、`m:` 动作。
- 执行时目标文件、文件夹或应用不存在，提示和日志都是「路径不存在」，不含路径。输入框不隐藏，焦点还在输入框里。
- 后端启动先读 `data/temp/index.cache`。缓存上的修改时间和长度与配置一致就直接用。不一致时，下一次查询再读配置并把缓存对齐。配置不可用时警告一次「配置不可用」，有缓存就继续用。
- 普通文字的搜索缓存不会因为对齐索引而被清空。拉起后端仍直接读 yaml 里的程序路径，不读这份缓存。
- `journal.log` 和 `opens.log` 只留最新 150 条，更早的丢掉。
- 版本号仍是 `0.5.0`。协议仍是 1。

### 编译

```text
cargo test --all-targets -- --test-threads=1
cargo clippy --all-targets -- -D warnings
cargo clippy --bin cb-backend --no-default-features -- -D warnings
```

55 个测试通过（库 49，前端 6），clippy 无警告。

### 请你手动看的项

1. 结束旧的命令方块进程后重新运行。输入一个不存在的文件，例如 `m:open_file C:\一个不存在的路径`，按回车。输入框不隐藏，右端是「路径不存在」。`/panel` 日志里有这条警告，没有完整路径。
2. 别名预提示仍在。`d:m` 后面是 `ihomo`，`a:l` 后面是 `ocalsend`。已经存在的别名回车后仍能打开。
3. 第一次运行后 `data/temp/index.cache` 会出现。再打开一次，别名搜索仍然正常。改完 `config.yaml` 后再查一次，新别名能被找到。
4. 日志超过 150 条时，只留下最新的 150 条。

## v0.7 离线中文语音识别

状态：待手动验收。

### 范围

- 主输入框不变。`/voice` 打开标题为 Voice 的窗口，Alt+F4 只关掉它。
- 快捷键 `Ctrl+Alt+C` 开或关麦克风。0.7 秒内再按一次无效。面板上「开启语音」开始听，「关闭语音」停止听。关掉 Voice 窗口不会松开麦克风。
- 「语音转文字表述」露在转写框外。框内居中，只留最新 50 个字。
- 音量滑条最左全部接受，最右全部拒绝。滑条下面有实时波纹，显示麦克风是否把声音送进前端。越过阈值的波纹是亮的，低于阈值的是暗的。启动词默认「小爱 小爱」。下拉可选「启动词」或「冷却」。中文字数超过设定值的指令放弃。确认写入 `data/setting/voice.yaml`。
- 默认识别是 sherpa-onnx Zipformer-CTC 中文 small INT8，约 60MB，放在 `data/setting/voice-model/zipformer_ctc`。`voice.yaml` 的 `model` 可以选择别的目录，例如 `sense_voice`。没有模型时提示「模型未就绪」。录音只留在内存里。识别线程默认 1。
- 打开程序时不启动语音。点「开启语音」或按 `Ctrl+Alt+C` 后才加载，面板先显示「正在开启」，就绪后才是「正在听」。
- 后端进程数和每个后端的线程池写在 `config.yaml` 的 `settings.backend.pool` 和 `threads`，默认都是 1，加起来不超过 3 个线程。面板最多再开到 3 个后端进程。
- 通过的指令写进输入框，不自动回车。麦克风开着且没有别的提示时，输入框右端是「正在听」。
- 版本号 `0.7.0`。协议仍是 1。

### 编译

```text
cargo test --all-targets -- --test-threads=1
cargo clippy --all-targets -- -D warnings
cargo clippy --bin cb-backend --no-default-features -- -D warnings
```

64 个测试通过（库 58，前端 6），clippy 无警告。新的后端进程日志是 `threads=1`。

### 请你手动看的项

1. 结束旧进程后重新运行。版本是 `0.7.0`。输入 `/v`，淡色是 `oice`。输入 `/voice` 回车，出现 Voice 窗口。主输入框还是原来那一条。Alt+F4 只关掉 Voice。
2. 结束旧进程后再打开。任务管理器里，还没点「开启语音」时，不该因为语音模型多出大约 0.5GB。点「开启语音」后面板先写「正在开启」，过一会儿变成「正在听」。这段时间界面还能动。
3. `data/setting/voice-model/zipformer_ctc` 里已有 `model.int8.onnx` 和 `tokens.txt`。没有这两份文件时，点「开启语音」，面板写「模型未就绪」。要换回 SenseVoice，把 `voice.yaml` 的 `model` 写成 `sense_voice`，模型放在 `voice-model/sense_voice`。
4. 点「开启语音」，或按 `Ctrl+Alt+C`。说一句短中文，停一下。转写框里出现文字，最长 50 个字。再按一次快捷键，麦克风关掉。0.7 秒内连按不会来回开关。加载过程中再按一次，麦克风不会打开。
5. 滑条拉到最右边后再说话，不再增加转写。拉回左边后又会转写。开启语音后，滑条下方的波纹跟着声音起伏；没声音时几乎是平线。低于横线的波纹变暗，越过横线的保持亮。关闭语音后回到平线。启动词选「启动词」时，说「小爱 小爱 打开记事本」，输入框变成「打开记事本」，不自动执行。字数设得很小再说长句，面板出现「指令过长」，输入框不改成这句。
6. 点「确认」后关掉程序再开，`/voice` 里的滑条、启动词、字数和下拉还是刚才的值。`config.yaml` 里 `pool` 和 `threads` 默认是 1。面板里多次点「后端」，进程数停在 3 个。
