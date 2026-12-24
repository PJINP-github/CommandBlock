多模态响应引擎快捷方式预设：

添加一个config.yaml文件，内部后端进程开启时自动读取，

类似：
# Command Block 快捷方式配置
# 保存位置建议：<config_dir>/shortcuts.yaml
# 解析优先级建议：shortcut_index.aliases -> shortcuts -> 直接路径 -> actions

version: 1
schema: command-block.shortcuts/v1

settings:
  expand_env: true              # 支持 %USERPROFILE% / $HOME 等变量展开
  case_sensitive: false
  default_open_mode:
    file: default               # 文件：系统默认关联打开
    folder: explorer            # 文件夹：文件管理器打开
    app: default                # 应用：直接启动
  action:
    timeout_ms: 5000
    allow_shell: false          # 默认禁止 shell 动作
    require_confirm_for_shell: true
  resolve_order:
    - alias                     # 先查 shortcut_index
    - shortcut                  # 再查 shortcuts
    - direct_path               # 再按直接路径判断
    - action                    # 最后查动作

# 范围域/前缀定义，后续可扩展其他模式
domains:
  'f:':
    kind: file
    open: default
    description: '文件'
  'd:':
    kind: folder
    open: explorer
    description: '文件夹'
  'a:':
    kind: app
    open: default
    description: '应用'
  'm:':
    kind: action
    open: execute
    description: '动作'
  'u:':
    kind: url
    open: default
    description: 'URL 预留模式'
  't:':
    kind: text
    open: copy
    description: '文本/复制预留模式'

# 显式快捷方式
shortcuts:
  files:
    - alias: mihomo-readme
      path: 'C:\AppStore\Mihomo\README.txt'
      open: default
      description: 'Mihomo README 文件'

  folders:
    - alias: mihomo
      path: 'C:\AppStore\Mihomo'
      open: explorer
      description: 'Mihomo 目录'

  apps:
    - alias: code
      path: 'C:\software\VSCode\Code.exe'
      args: []
      cwd: ''
      env: {}
      open: default
      description: 'VS Code'


# 动作通用保存格式:由agent自动定义动作rs格式，比如以下创建：运行某一个python脚本、打开powershell管理员输入grok、自动化网页等等，由后来者预设，目前只是留足后者设计的空间和大致通用描述结构。
actions:
  definitions:
**
# 快捷索引/别名表
# key 支持：a:code / d:mihomo / f:readme / m:mihomo / u:github / t:hello
shortcut_index:
  aliases:
    - key: 'a:code'
      target: 'a:C:\software\VSCode\Code.exe'
      description: '应用快捷索引：a:code 等价于 a:C:\software\VSCode\Code.exe'

    - key: 'd:mihomo'
      target: 'd:C:\AppStore\Mihomo'
      description: '目录快捷索引：d:mihomo 等价于 d:C:\AppStore\Mihomo'

    - key: 'f:readme'
      target: 'f:C:\AppStore\Mihomo\README.txt'
      description: '文件快捷索引：f:readme 等价于 f:C:\AppStore\Mihomo\README.txt'

    - key: 'm:mihomo'
      target: 'm:open_mihomo'
      description: '动作快捷索引：m:mihomo 等价于 m:open_mihomo'

    - key: 'u:github'
      target: 'u:https://github.com'
      description: 'URL 预留模式示例'

    - key: 't:hello'
      target: 't:hello'
      description: '文本/复制预留模式示例'

# 预留的后续模式，Agent 实现时只做注册与扩展点，不强制实现
reserved_modes:
  - prefix: 'p:'
    kind: preset
    description: '预留：预设组合/流程'
  - prefix: 'x:'
    kind: custom
    description: '预留：插件或自定义扩展'