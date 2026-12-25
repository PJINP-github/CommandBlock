# Windows-命令方块

后台常驻本地的命令面板，仿制vscode 的命令模式；
屏幕中间一个输入框，用来打开文件、文件夹、应用和网址，复制文本，执行已登记的动作。
也可以用离线中文语音把指令写进输入框。
<img width="1141" height="263" alt="图片" src="https://github.com/user-attachments/assets/d230330f-4510-493c-a28f-df38f8c8fac2" />

命令方块 分成两个：`cb-frontend.exe` 是界面，`cb-backend.exe` 是后端。前端按配置和设置 
拉起后端，允许后端多进程或者启动多个

#### 热键

支持快捷键快速打开和自动隐藏：
      | 按键 | 作用 |
      | --- | --- |
      | `Ctrl+Alt+Z` | 显示并聚焦。刚才如果是隐藏的，输入框会被清空 |
      | `Ctrl+Alt+X` | 隐藏 |
      | `Esc` 或关闭窗口 | 隐藏 |
      | 失焦 | 约 150 毫秒后隐藏 |
      | `Ctrl+Alt+C` | 开始或停止听写。0.7 秒内再按一次无效 |
      | `Tab` | 接受后面的淡色补全 |
      | `Enter` | 执行当前输入。成功后隐藏。失败时留在输入框里 |




这会编译调试版并打开前端，终端里能看到日志。`run_windows.bat roll` 只重新编译后端。

发布包解压后，双击目录里的 `cb-frontend.exe`。发布版不弹出终端。关掉输入框只是隐藏，进程继续留着。要退出，在任务管理器里结束 `cb-frontend.exe`。


#### 输入
  
    | 前缀 | 作用 |
    | --- | --- |
    | `f:` | 文件 |
    | `d:` | 文件夹 |
    | `a:` | 应用 |
    | `m:` | 动作 |
    | `u:` | 网址 |
    | `t:` | 文本，复制到剪贴板 |
    | `p:`、`x:` | 保留，尚未实现 |

前缀后面再输入至少一个字符，会在已输入文字后面画出淡色的剩余部分。普通文字回车不打开程序，只隐藏输入框。

    | 输入 | 作用 |
    | --- | --- |
    | `/panel` | 仪表盘。查看前后端、短日志，以及打开次数最多的 3 个和最近的 2 个 |
    | `/setting` | 往配置里添加文件、文件夹、应用、网址或文本的别名 |
    | `/voice` | 语音面板。看识别结果，调整音量和启动词 |
<img width="964" height="587" alt="图片" src="https://github.com/user-attachments/assets/36fad53a-0c98-4a18-ba98-3f7c597f2a81" />
<img width="1084" height="527" alt="图片" src="https://github.com/user-attachments/assets/4cc26115-2748-4cc7-adc0-8fee2ffced4d" />
<img width="1230" height="738" alt="图片" src="https://github.com/user-attachments/assets/ba59c76f-973a-4726-baad-3951f9fb5d18" />

## 配置
语音转文字采用的轻量化 zipformer_ctc 模型，目前效果适配还会继续优化
    | 路径 | 内容 |
    | --- | --- |
    | `data/setting/config.yaml` | 快捷方式、后端程序名、进程数和线程数 |
    | `data/setting/voice.yaml` | 音量、启动词、字数、匹配方式、模型目录、识别线程 |
    | `data/setting/voice-model/zipformer_ctc/` | 默认模型 `model.int8.onnx` 和 `tokens.txt` |
    | `data/temp/` | 运行时缓存。可以整段删除 |
线程设置：
  后端默认是前端旁边的 `cb-backend.exe`。`pool` 和 `threads` 默认都是 1，两者相乘不超过 3。`allow_shell` 默认关闭。
语音功能开关：
  打开程序时不听写。进入 `/voice` 后点「开启语音」，或按 `Ctrl+Alt+C`，才加载模型。没有模型时面板写「模型未就绪」。录音不写入磁盘。
  
#### 启动
在仓库里开发：
```bat
doc\Scripts\run_windows.bat
```

识别模型要自己放到 `voice-model` 下面的对应目录。
