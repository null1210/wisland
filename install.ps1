#requires -Version 5.1
<#
.SYNOPSIS
安装 Wisland Rust 原生版到指定目录，并创建桌面快捷方式。

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Destination "D:\Wisland"
#>
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [string]$Destination,
    [string]$ShortcutName = "Wisland",
    [switch]$NoShortcut,
    [switch]$Launch
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Repo = "null1210/wisland"
$ReleaseAsset = "wisland-rs-setup.zip"
$AssetUrl = "https://github.com/$Repo/releases/latest/download/$ReleaseAsset"

function Resolve-FullPath {
    param([string]$Path)
    if (-not [System.IO.Path]::IsPathRooted($Path)) {
        $Path = Join-Path (Get-Location).Path $Path
    }
    return [System.IO.Path]::GetFullPath($Path)
}

function Download-File {
    param([string]$Url, [string]$OutFile)
    $errors = [System.Collections.Generic.List[string]]::new()

    try {
        Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing -TimeoutSec 120 -ErrorAction Stop
        if ((Test-Path -LiteralPath $OutFile) -and ((Get-Item -LiteralPath $OutFile).Length -gt 100000)) {
            return $true
        }
        $errors.Add("Invoke-WebRequest: file too small")
    } catch {
        $errors.Add("Invoke-WebRequest: $($_.Exception.Message)")
    }

    $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($null -ne $curl) {
        $proxies = [System.Collections.Generic.List[string]]::new()
        foreach ($envName in @("HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy")) {
            $v = [Environment]::GetEnvironmentVariable($envName)
            if (-not [string]::IsNullOrWhiteSpace($v) -and -not $proxies.Contains($v)) {
                $proxies.Add($v)
            }
        }
        foreach ($p in @("http://127.0.0.1:7897", "http://127.0.0.1:7890", "http://127.0.0.1:10809")) {
            if (-not $proxies.Contains($p)) { $proxies.Add($p) }
        }

        $attempts = @($null)
        foreach ($p in $proxies) { $attempts += $p }
        foreach ($proxy in $attempts) {
            try {
                if (Test-Path -LiteralPath $OutFile) { Remove-Item -LiteralPath $OutFile -Force -ErrorAction SilentlyContinue }
                $curlArgs = @("-sS", "-fL", "--retry", "2", "--connect-timeout", "15", "-o", $OutFile)
                if ($null -ne $proxy -and -not [string]::IsNullOrWhiteSpace($proxy)) {
                    $curlArgs += @("-x", $proxy)
                }
                $curlArgs += $Url
                & curl.exe @curlArgs 2>$null | Out-Null
                if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $OutFile) -and ((Get-Item -LiteralPath $OutFile).Length -gt 100000)) {
                    return $true
                }
                $errors.Add("curl($proxy): exit $LASTEXITCODE")
            } catch {
                $errors.Add("curl($proxy): $($_.Exception.Message)")
            }
        }
    }

    Write-Warning ("下载失败：" + ($errors -join " | "))
    return $false
}

function Find-Exe {
    param([string]$Root)
    $found = Get-ChildItem -LiteralPath $Root -Recurse -Filter "wisland-rs.exe" -File -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($null -eq $found) { return $null }
    return $found.FullName
}

$dest = Resolve-FullPath $Destination
New-Item -ItemType Directory -Force -Path $dest | Out-Null

$work = Join-Path $env:TEMP ("wisland-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $work | Out-Null

try {
    $exeSource = $null
    $zip = Join-Path $work $ReleaseAsset

    Write-Host "正在下载 Wisland Rust 原生版预编译包..."
    if (Download-File -Url $AssetUrl -OutFile $zip) {
        $pkg = Join-Path $work "pkg"
        Expand-Archive -LiteralPath $zip -DestinationPath $pkg -Force
        $exeSource = Find-Exe -Root $pkg
        if ($null -eq $exeSource) {
            throw "预编译包中没有找到 wisland-rs.exe"
        }
    } else {
        Write-Host "未能从 Release 下载，尝试从源码编译（需要 Cargo 工具链）..."
        $scriptDir = $PSScriptRoot
        if ([string]::IsNullOrWhiteSpace($scriptDir)) { $scriptDir = (Get-Location).Path }
        $srcDir = Join-Path $scriptDir "wisland-rs"
        if (-not (Test-Path -LiteralPath (Join-Path $srcDir "Cargo.toml"))) {
            throw "当前目录没有 wisland-rs 源码。请先 git clone https://github.com/$Repo.git 后，在仓库根目录重新运行本脚本。"
        }

        $cargo = Get-Command cargo -ErrorAction SilentlyContinue
        if ($null -eq $cargo) {
            $fallbackCargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
            if (Test-Path -LiteralPath $fallbackCargo) {
                $cargoExe = $fallbackCargo
            } else {
                throw "本机没有可用的 Cargo。请先安装 Rust（https://rustup.rs）和 Visual Studio C++ 桌面开发组件，再重新运行安装脚本，或检查网络/代理后重试下载预编译包。"
            }
        } else {
            $cargoExe = $cargo.Source
        }

        Push-Location -LiteralPath $srcDir
        try {
            & $cargoExe build --release
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build --release 失败（退出码 $LASTEXITCODE）"
            }
        } finally {
            Pop-Location
        }

        $built = Join-Path $srcDir "target\release\wisland-rs.exe"
        if (-not (Test-Path -LiteralPath $built)) {
            throw "编译完成但没有找到 $built"
        }
        $exeSource = $built
    }

    $targetExe = Join-Path $dest "wisland-rs.exe"
    Get-Process -Name "wisland-rs" -ErrorAction SilentlyContinue |
        Where-Object {
            try { $_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $targetExe) } catch { $false }
        } |
        Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 250

    Copy-Item -LiteralPath $exeSource -Destination $targetExe -Force

    # 便携启动器：工作目录固定为安装目录，data\ 也跟随安装目录
    $vbsPath = Join-Path $dest "Wisland.vbs"
    $vbs = @'
Set fso = CreateObject("Scripting.FileSystemObject")
dir = fso.GetParentFolderName(WScript.ScriptFullName)
Set ws = CreateObject("WScript.Shell")
ws.Environment("PROCESS")("WISLAND_RS_DATA") = dir & "\data"
ws.CurrentDirectory = dir
exe = dir & "\wisland-rs.exe"
If Not fso.FileExists(exe) Then
    MsgBox "wisland-rs.exe not found. Please run install.ps1 again.", vbExclamation, "Wisland"
    WScript.Quit 1
End If
ws.Run """" & exe & """", 0, False
'@
    Set-Content -LiteralPath $vbsPath -Value $vbs -Encoding ASCII

    $shortcutPath = $null
    if (-not $NoShortcut) {
        $desktop = [Environment]::GetFolderPath("Desktop")
        $shortcutPath = Join-Path $desktop ($ShortcutName + ".lnk")
        $wsh = New-Object -ComObject WScript.Shell
        $sc = $wsh.CreateShortcut($shortcutPath)
        $sc.TargetPath = Join-Path $env:WINDIR "System32\wscript.exe"
        $sc.Arguments = '"' + $vbsPath + '"'
        $sc.WorkingDirectory = $dest
        $sc.IconLocation = $targetExe + ",0"
        $sc.Description = "Wisland Rust 灵动岛"
        $sc.Save()
        [System.Runtime.InteropServices.Marshal]::ReleaseComObject($sc) | Out-Null
        [System.Runtime.InteropServices.Marshal]::ReleaseComObject($wsh) | Out-Null
    }

    Write-Host "Installed: $targetExe"
    Write-Host "Launcher: $vbsPath"
    if ($null -ne $shortcutPath) {
        Write-Host "Shortcut: $shortcutPath"
    } else {
        Write-Host "Shortcut: skipped"
    }

    if ($Launch) {
        Start-Process -FilePath "wscript.exe" -ArgumentList ('"' + $vbsPath + '"') | Out-Null
    }
} finally {
    if (Test-Path -LiteralPath $work) {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}