# Pack a portable Command Block folder and zip it.
# After unzip, double-click cb-frontend.exe.
#
#   powershell -ExecutionPolicy Bypass -File doc\Scripts\pack_windows.ps1
#   powershell -ExecutionPolicy Bypass -File doc\Scripts\pack_windows.ps1 -NoBuild
#   powershell -ExecutionPolicy Bypass -File doc\Scripts\pack_windows.ps1 -IncludeAllModels
#
# Output: dist\command-block-<version>-windows-x64.zip
# This file is UTF-8 with BOM so Windows PowerShell 5.1 reads the Chinese text.

param(
    [switch]$NoBuild,
    [switch]$IncludeAllModels
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Root = (Resolve-Path (Join-Path $ScriptDir "..\..")).Path
$CargoToml = Join-Path $Root "Cargo.toml"
$ReleaseDir = Join-Path $Root "target\release"

function Read-Version {
    $text = [System.IO.File]::ReadAllText($CargoToml)
    $match = [regex]::Match($text, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $match.Success) {
        throw "Cargo.toml 里没有版本号。"
    }
    return $match.Groups[1].Value
}

function Find-CrtDll([string]$Name) {
    $beside = Join-Path $ReleaseDir $Name
    if (Test-Path -LiteralPath $beside) {
        return $beside
    }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $vswhere) {
        $found = & $vswhere -latest -products * -find "VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\$Name"
        if ($LASTEXITCODE -eq 0 -and $found) {
            $path = @($found) | Select-Object -Last 1
            if ($path -and (Test-Path -LiteralPath $path)) {
                return $path
            }
        }
    }
    $system = Join-Path $env:SystemRoot (Join-Path "System32" $Name)
    if (Test-Path -LiteralPath $system) {
        return $system
    }
    return $null
}

function Copy-VoiceModel([string]$SourceDir, [string]$DestDir) {
    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    $copied = $false
    foreach ($fileName in @("model.int8.onnx", "model.onnx", "tokens.txt")) {
        $file = Join-Path $SourceDir $fileName
        if (Test-Path -LiteralPath $file) {
            Copy-Item -LiteralPath $file -Destination (Join-Path $DestDir $fileName)
            $copied = $true
        }
    }
    if (-not $copied) {
        throw "语音模型目录里没有 model.int8.onnx 或 tokens.txt。"
    }
}

$Version = Read-Version
$PackageName = "command-block-$Version-windows-x64"
$Dist = Join-Path $Root "dist"
$Stage = Join-Path $Dist $PackageName
$Zip = Join-Path $Dist "$PackageName.zip"

if (-not $NoBuild) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "找不到 cargo。请先安装 Rust，并重新打开终端。"
    }
    Write-Output "正在编译发布版前端和后端..."
    Push-Location $Root
    try {
        $env:CARGO_TERM_PROGRESS_WHEN = "never"
        & cargo build --release --bins
        if ($LASTEXITCODE -ne 0) {
            throw "编译失败。"
        }
    }
    finally {
        Pop-Location
    }
}

$Frontend = Join-Path $ReleaseDir "cb-frontend.exe"
$Backend = Join-Path $ReleaseDir "cb-backend.exe"
if (-not (Test-Path -LiteralPath $Frontend) -or -not (Test-Path -LiteralPath $Backend)) {
    throw "找不到发布版 exe。请先成功执行 cargo build --release --bins。"
}

$Config = Join-Path $Root "data\setting\config.yaml"
if (-not (Test-Path -LiteralPath $Config)) {
    throw "找不到 data\setting\config.yaml。"
}

if (Test-Path -LiteralPath $Stage) {
    Remove-Item -LiteralPath $Stage -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

Copy-Item -LiteralPath $Frontend -Destination (Join-Path $Stage "cb-frontend.exe")
Copy-Item -LiteralPath $Backend -Destination (Join-Path $Stage "cb-backend.exe")
Get-ChildItem -LiteralPath $ReleaseDir -File -Filter "*.dll" | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $Stage $_.Name)
}

foreach ($crtName in @("VCRUNTIME140.dll", "VCRUNTIME140_1.dll")) {
    $crt = Find-CrtDll $crtName
    if (-not $crt) {
        throw "找不到 $crtName。发布包需要这份 VC 运行库，否则换一台电脑可能打不开。"
    }
    Copy-Item -LiteralPath $crt -Destination (Join-Path $Stage $crtName)
}

$Setting = Join-Path $Stage "data\setting"
New-Item -ItemType Directory -Force -Path $Setting | Out-Null
Copy-Item -LiteralPath $Config -Destination (Join-Path $Setting "config.yaml")
$configText = [System.IO.File]::ReadAllText((Join-Path $Setting "config.yaml"))
if ($configText -notmatch '(?m)^\s*exe:\s*cb-backend\.exe\s*$') {
    Write-Warning "config.yaml 里的后端不是 cb-backend.exe。解压后请让它和前端放在同一层，或把该项改成 cb-backend.exe。"
}

$Voice = Join-Path $Root "data\setting\voice.yaml"
if (Test-Path -LiteralPath $Voice) {
    Copy-Item -LiteralPath $Voice -Destination (Join-Path $Setting "voice.yaml")
}

$ModelRoot = Join-Path $Root "data\setting\voice-model"
$ModelNames = @("zipformer_ctc")
if ($IncludeAllModels -and (Test-Path -LiteralPath $ModelRoot)) {
    $ModelNames = @(Get-ChildItem -LiteralPath $ModelRoot -Directory | ForEach-Object { $_.Name })
}
foreach ($modelName in $ModelNames) {
    $source = Join-Path $ModelRoot $modelName
    if (-not (Test-Path -LiteralPath $source)) {
        Write-Warning "没有语音模型 $modelName。包仍可启动，开启语音时会提示模型未就绪。"
        continue
    }
    Copy-VoiceModel $source (Join-Path (Join-Path $Setting "voice-model") $modelName)
}

$Readme = @"
命令方块 $Version

解压后双击 cb-frontend.exe 启动。不会弹出终端窗口。
后端 cb-backend.exe 要和前端放在同一层，前端按 data\setting\config.yaml 拉起它。
配置在 data\setting。默认识别模型在 data\setting\voice-model\zipformer_ctc。
data\temp 是运行时缓存，可以整段删除。
"@
$Utf8Bom = New-Object System.Text.UTF8Encoding $true
$readmeText = ($Readme -replace "`r`n", "`n") -replace "`n", "`r`n"
[System.IO.File]::WriteAllText((Join-Path $Stage "README.txt"), $readmeText, $Utf8Bom)

Add-Type -AssemblyName System.IO.Compression.FileSystem
if (Test-Path -LiteralPath $Zip) {
    Remove-Item -LiteralPath $Zip -Force
}
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $Stage,
    $Zip,
    [System.IO.Compression.CompressionLevel]::Optimal,
    $true)

Remove-Item -LiteralPath $Stage -Recurse -Force
$zipItem = Get-Item -LiteralPath $Zip
Write-Output ("已打包 {0}" -f $zipItem.FullName)
Write-Output ("大小 {0} 字节" -f $zipItem.Length)
Write-Output "解压后双击 cb-frontend.exe。"
