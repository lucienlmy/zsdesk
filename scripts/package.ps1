<#
.SYNOPSIS
Builds verified Windows x64 editions, portable ZIPs, and optional installers.
.EXAMPLE
./scripts/package.ps1 -WorkDir C:\Build\ZSDesk -TargetDir C:\Build\ZSDesk-target -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
#>
param(
    [ValidateSet('standard','network','desktop','full','themed','desktop-box')][string[]]$Editions = @('standard','network','desktop','full','themed','desktop-box'),
    [string]$WorkDir = (Join-Path ([IO.Path]::GetTempPath()) 'ZSDesk-build'),
    [string]$TargetDir = $env:CARGO_TARGET_DIR,
    [string]$OutputDir,
    [string]$RoutingDir,
    [string]$InnoCompiler,
    [string]$CompactCompiler,
    [string]$CompactPython = "python",
    [string]$ListaryBuildRoot,
    [switch]$SkipBuild,
    [string]$BinaryPath
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$WorkDir = [IO.Path]::GetFullPath($WorkDir)
if (-not $TargetDir) { $TargetDir = Join-Path $WorkDir 'target' }
$TargetDir = [IO.Path]::GetFullPath($TargetDir)
$version = [regex]::Match((Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw), '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
$updateFolder=(Get-Content -LiteralPath (Join-Path $root 'packaging\lanzou-folder.txt') -Raw).Trim()
if ($updateFolder -notmatch '^https://(www\.)?ilanzou\.com/s/[A-Za-z0-9_-]{1,128}$') {throw 'A public ZSDesk update folder is required for packaging'}
if ($version -notmatch '^\d+\.\d+\.\d+([+-][A-Za-z0-9.-]+)?$') { throw 'Workspace version is invalid' }
if (-not $OutputDir) { $OutputDir = Join-Path $root "releases\$version" }
$OutputDir = [IO.Path]::GetFullPath($OutputDir)
if ($SkipBuild -and ($Editions.Count -ne 1 -or -not $BinaryPath)) { throw '-SkipBuild requires one edition and an explicit -BinaryPath' }
if ((New-Object IO.DriveInfo ([IO.Path]::GetPathRoot($TargetDir))).AvailableFreeSpace -lt 10GB) { throw 'Less than 10 GiB available on the build volume' }
$definitions = @{
    standard = @{ Name='标准版'; Features=@(); Network=$false; Desktop=$false; Themed=$false }
    network = @{ Name='网络版'; Features=@('network'); Network=$true; Desktop=$false; Themed=$false }
    desktop = @{ Name='桌面版'; Features=@('desktop'); Network=$false; Desktop=$true; Themed=$false }
    full = @{ Name='全量版'; Features=@('network','desktop'); Network=$true; Desktop=$true; Themed=$false }
    themed = @{ Name='主题版'; Features=@('network','desktop','themed'); Network=$true; Desktop=$true; Themed=$true }
    'desktop-box' = @{ Name='桌面盒子独立版'; Features=@('desktop-box'); Network=$false; Desktop=$true; Themed=$false; DesktopOnly=$true }
}
foreach ($path in @($WorkDir,$TargetDir,$OutputDir)) { [IO.Directory]::CreateDirectory($path) | Out-Null }
$lock = [IO.File]::Open((Join-Path $TargetDir 'zsdesk-package.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
$env:CARGO_TARGET_DIR=$TargetDir
$env:CARGO_INCREMENTAL='0'
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:CARGO_PROFILE_RELEASE_DEBUG='0'
$zsui=Join-Path (Split-Path -Parent $root) 'zsui'
$env:CARGO_ENCODED_RUSTFLAGS=@("--remap-path-prefix=$root=/src/zsdesk","--remap-path-prefix=$zsui=/src/zsui","--remap-path-prefix=$env:USERPROFILE=/user","--remap-path-prefix=$TargetDir=/target",'-C','link-arg=/PDBALTPATH:zsdesk.pdb','-C','target-feature=+crt-static') -join [char]31
$env:TEMP=Join-Path $WorkDir 'temp'
$env:TMP=$env:TEMP
[IO.Directory]::CreateDirectory($env:TEMP) | Out-Null

function Get-BuildInfo([string]$Path) {
    if ((Get-Item -LiteralPath $Path).VersionInfo.ProductVersion -ne $version) { throw 'The executable resource version differs from the workspace version' }
    $resource=(Get-Item -LiteralPath $Path).VersionInfo
    $numeric=[version](($version -split '[-+]')[0])
    if($resource.FileMajorPart -ne $numeric.Major -or $resource.FileMinorPart -ne $numeric.Minor -or $resource.FileBuildPart -ne $numeric.Build -or $resource.FilePrivatePart -ne 0 -or
       $resource.ProductMajorPart -ne $numeric.Major -or $resource.ProductMinorPart -ne $numeric.Minor -or $resource.ProductBuildPart -ne $numeric.Build -or $resource.ProductPrivatePart -ne 0){
        throw 'The executable numeric resource version differs from the workspace version'
    }
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName=$Path; $start.Arguments='--build-info'; $start.UseShellExecute=$false
    $start.CreateNoWindow=$true; $start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
    $start.RedirectStandardOutput=$true; $start.RedirectStandardError=$true
    $process = [Diagnostics.Process]::Start($start)
    try {
        $output=$process.StandardOutput.ReadToEndAsync(); $errorOutput=$process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(10000)) { $process.Kill(); $process.WaitForExit(); throw 'The owned build identity query timed out' }
        if ($process.ExitCode -ne 0) { throw "Build identity query failed: $($errorOutput.GetAwaiter().GetResult())" }
        return ($output.GetAwaiter().GetResult() | ConvertFrom-Json)
    } finally { $process.Dispose() }
}

function Write-Json([string]$Path,$Value) {
    $Value | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $Path -Encoding utf8
}

function Assert-ChildPath([string]$Path,[string]$Parent) {
    $absolute=[IO.Path]::GetFullPath($Path)
    $boundary=[IO.Path]::GetFullPath($Parent).TrimEnd('\')+'\'
    if (-not $absolute.StartsWith($boundary,[StringComparison]::OrdinalIgnoreCase)) { throw "Path is outside its declared root: $absolute" }
    if (Test-Path -LiteralPath $absolute) {
        if ((Get-Item -LiteralPath $absolute).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Reparse points are not package targets: $absolute" }
    }
}

function Write-PackageLicenses([string]$Source,[string]$Destination) {
    # Retain named project notices and include the complete, byte-identical
    # license text once for each group of dependencies that share it.
    [void][IO.Directory]::CreateDirectory($Destination)
    $groups=[ordered]@{}
    foreach($file in (Get-ChildItem -LiteralPath $Source -File -Recurse | Sort-Object FullName)){
        $name=$file.FullName.Substring($Source.Length+1).Replace('\','/')
        if($name -in @('NOTICE.txt','Native-menu-MIT.txt','MinHook-BSD.txt','ZSUI-MPL-2.0.txt','Archive-components.txt','SQLite-PublicDomain.txt')){
            Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $Destination $name)
            continue
        }
        $hash=(Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
        if(!$groups.Contains($hash)){$groups[$hash]=[Collections.Generic.List[string]]::new()}
        $groups[$hash].Add($name)
    }
    $path=Join-Path $Destination 'Dependency-licenses.txt'
    $out=[IO.File]::Open($path,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
    try{
        foreach($key in $groups.Keys){
            $names=$groups[$key]
            $data=[IO.File]::ReadAllBytes((Join-Path $Source $names[0]))
            $heading=[Text.Encoding]::UTF8.GetBytes(("`r`n"+('='*66)+"`r`n"+($names -join "`r`n")+"`r`n"+('-'*66)+"`r`n"))
            $out.Write($heading,0,$heading.Length)
            $out.Write($data,0,$data.Length)
            $out.WriteByte(10)
        }
    }finally{$out.Dispose()}
}

function Assert-Payload([string]$Directory,$Manifest) {
    $actual = @(Get-ChildItem -LiteralPath $Directory -Recurse -File)
    if ($actual.Count -ne $Manifest.files.Count+1) { throw 'Unexpected files in package payload' }
    foreach ($entry in $Manifest.files.GetEnumerator()) {
        $file=Join-Path $Directory $entry.Key
        if ((Get-Item -LiteralPath $file).Length -ne $entry.Value.bytes -or (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() -ne $entry.Value.sha256) { throw "Payload hash mismatch: $($entry.Key)" }
    }
}

try {
    if (@($Editions | Where-Object { $_ -ne 'desktop-box' }).Count) {
        if (-not $ListaryBuildRoot) { $ListaryBuildRoot=Join-Path $WorkDir 'listary-build' }
        $ListaryBuildRoot=[IO.Path]::GetFullPath($ListaryBuildRoot)
        $project=Join-Path $root 'native\listary\Listary.FileAppPlugin.ZSDesk.csproj'
        & dotnet build $project --configuration Release "-p:ZSDeskBuildRoot=$ListaryBuildRoot" '-p:RestoreLockedMode=true' '-p:DebugType=None'
        if ($LASTEXITCODE) { throw 'Listary folder provider build failed' }
        $pluginOutput=Join-Path $ListaryBuildRoot 'Listary.FileAppPlugin.ZSDesk\bin\Release\net48'
    }
    foreach ($edition in $Editions) {
        $definition=$definitions[$edition]
        $name="ZSDesk-$version-$edition-x64"
        $stage=Join-Path $WorkDir $name
        $destination=Join-Path $OutputDir $name
        Assert-ChildPath $stage $WorkDir
        Assert-ChildPath $destination $OutputDir
        if ((Test-Path -LiteralPath $stage) -or (Test-Path -LiteralPath $destination) -or (Test-Path -LiteralPath "$destination.zip")) { throw "Existing package retained; inspect it before retrying: $name" }
        $flags=@('build','--release','--locked','-p','zsdesk-app','--manifest-path',(Join-Path $root 'Cargo.toml'))
        if ($edition -ne 'full') {
            $flags += '--no-default-features'
            if ($definition.Features.Count) { $flags += @('--features',($definition.Features -join ',')) }
        }
        $state=[ordered]@{project='ZSDesk';version=$version;edition=$edition;source=$root;target=$TargetDir;profile='release';features=$definition.Features;pid=$PID;state='running';started=[DateTimeOffset]::Now.ToString('o')}
        Write-Json (Join-Path $WorkDir 'package-state.current.json') $state
        if (-not $SkipBuild) {
            & cargo @flags --message-format=json-render-diagnostics 1>(Join-Path $WorkDir "cargo.$edition.current.jsonl")
            if ($LASTEXITCODE -ne 0) { throw "Cargo failed for $edition" }
            $exe=Join-Path $TargetDir 'release\zsdesk-app.exe'
        } else { $exe=[IO.Path]::GetFullPath($BinaryPath) }
        $identity=Get-BuildInfo $exe
        if ($identity.product -ne 'ZSDesk' -or $identity.version -ne $version -or $identity.edition -ne $edition -or $identity.network -ne $definition.Network -or $identity.desktop -ne $definition.Desktop -or $identity.themed -ne $definition.Themed -or [bool]$identity.desktop_only -ne [bool]$definition.DesktopOnly) { throw "Executable edition/version mismatch: $edition" }
        [IO.Directory]::CreateDirectory($stage) | Out-Null
        Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'ZSDesk.exe')
        $windowHook=(Get-Content -LiteralPath (Join-Path $TargetDir 'release\ZSDeskWindowHook.name') -Raw).Trim()
        if($windowHook -notmatch '^ZSDeskWindowHook-[0-9a-f]{16}\.dll$'){throw 'Invalid window hook identity'}
        Copy-Item -LiteralPath (Join-Path $TargetDir "release\$windowHook") -Destination (Join-Path $stage $windowHook)
        Write-PackageLicenses (Join-Path $root 'packaging\licenses') (Join-Path $stage 'licenses')
        Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $stage 'LICENSE.txt')
        # Keep the three most recent releases available offline. The complete
        # history remains in the repository and is linked from the package.
        $history=[IO.File]::ReadAllText((Join-Path $root 'CHANGELOG.md'))
        $sections=[regex]::Matches($history,'(?m)^## [0-9]+\.[0-9]+\.[0-9]+\b')
        if($sections.Count -gt 3) {
            $history=$history.Substring(0,$sections[3].Index).TrimEnd()+"`r`n`r`n[完整更新日志 / Full changelog](https://github.com/qiu7824/zsdesk/blob/main/CHANGELOG.md)`r`n"
        }
        [IO.File]::WriteAllText((Join-Path $stage 'CHANGELOG.md'),$history,[Text.UTF8Encoding]::new($false))
        Copy-Item -LiteralPath (Join-Path $root 'THIRD-PARTY-NOTICES.txt') -Destination (Join-Path $stage 'THIRD-PARTY-NOTICES.txt')
        if (-not $definition.DesktopOnly) {
            $launcher=Join-Path (Split-Path -Parent $exe) 'space_cleanup.exe'
            if (Test-Path -LiteralPath $launcher -PathType Leaf) {
                Copy-Item -LiteralPath $launcher -Destination (Join-Path $stage '空间清理.exe')
            } elseif (-not $SkipBuild) { throw 'Missing storage cleanup launcher' }
            $listaryStage=Join-Path $stage 'integrations\listary'
            [IO.Directory]::CreateDirectory($listaryStage) | Out-Null
            $provider=Join-Path $listaryStage 'FileAppPlugins\ZSDesk'
            [IO.Directory]::CreateDirectory($provider) | Out-Null
            # The file manager host supplies the FileAppPlugin contract.
            foreach ($file in @('Listary.FileAppPlugin.ZSDesk.dll','ListaryPluginManifest.json','Icon.png')) {
                Copy-Item -LiteralPath (Join-Path $pluginOutput $file) -Destination $provider
            }
            Copy-Item -LiteralPath (Join-Path $root 'native\listary\Prepare-Listary7.ps1') -Destination (Join-Path $listaryStage 'Prepare-Listary7.ps1')
            Copy-Item -LiteralPath (Join-Path $root 'native\listary\README.md') -Destination (Join-Path $listaryStage 'README.md')
        }
        if ($RoutingDir -and -not $definition.DesktopOnly) {
            $routingFiles=@('ShellRoutingControl.exe','ZSDeskRevealRouter.dll','manifest.json','MinHook-LICENSE.txt')
            [IO.Directory]::CreateDirectory((Join-Path $stage 'routing')) | Out-Null
            foreach ($file in $routingFiles) { Copy-Item -LiteralPath (Join-Path $RoutingDir $file) -Destination (Join-Path $stage "routing\$file") }
        }
        $readme=@("ZSDesk $version $($definition.Name) — Windows x64",'',
            '运行 ZSDesk.exe 打开文件管理器；--classic-menu 使用原版菜单。',
            '左侧“网络”还在加载时，可直接点击本地盘符或文件夹切换。隐藏“网络”入口后仍可在地址栏输入 \\NAS\共享名。Windows 返回错误码时会在状态栏显示。',
            '系统集成中的默认文件夹接管与多标签文件选择分别设置。启用多标签文件选择后，Excel 可通过“文件 → 打开 → 浏览”或 Ctrl+F12 选择工作簿。只读、修复等操作请点“返回 Excel 打开窗口”。',
            'Alt+Shift+P 打开详细信息，Alt+P 打开文件预览。两栏可拖动左侧分隔条调宽，宽度分别保存。需要原生属性编辑时，在“查看”中选择“使用系统详细信息窗格”。',
            '右键单击顶部或两侧标签栏的空白处，默认打开 Windows 窗口菜单。要改为关页，请勾选“≡ → 标签页 → 右键标签栏空白处关闭当前标签”。',
            '点击搜索结果的名称、修改日期或大小列可切换升降序。重新排序会从全部匹配项的第一页开始显示。',
            '便携版如未看到旧版收藏和标签页，可在“≡ → 配置目录”从本机旧版或旧版文件夹导入。确认后完全退出再启动，原会话会备份到 data 下的 before-import-时间戳 目录。',
            '空间清理可从命令栏“…”或空间清理.exe 打开。“清理规则”中可开启扩展应用缓存和旧日志，重新扫描后手动勾选。',
            '聊天附件在“强制保护”中按月查看，也可直接选聊天存储文件夹。附件、聊天数据库和 CAD 备份不参与回收。旧驱动和 Windows.old 请从“清理规则”打开 Windows 磁盘清理，清理旧安装后无法回退系统。',
            '≡ → 布局 → 排序与文件夹标记，可开启缩略图下的文件夹大小、快捷排序、分辨率排序、文件夹置顶和颜色标记。',
            '≡ → 标签页，可开启 Ctrl + 左键单击文件夹新建标签页。缩略图大小和 Ctrl 单击默认关闭。',
            '书签栏默认下拉。点分类或收藏文件夹的图标，再滑过相邻书签即可切换。点文件夹名称可直接打开。',
            '≡ → 布局 → 导航窗格选项，开启图钉后拖动固定项的图钉或按 Ctrl+↑ / ↓ 调整顺序。',
            '关于 ZSDesk 可查看反馈 QQ 群 1081902270。',
            'Ctrl+F 在主窗口搜索文件；Alt+P 切换预览窗格；空格打开快速预览。',
            'Ctrl+Shift+A 反向选择；地址栏支持 pwsh、powershell、nu 和 nushell。',
            '≡ → 系统集成 → 开机启动与全局快捷键：设置登录常驻及唤起主窗口搜索的全局快捷键。',
            '≡ → 布局、标签页、预览与操作、搜索：界面与搜索选项。',
            '≡ → 右键菜单：选择菜单样式和显示的命令。',
            '≡ → 系统集成：文件夹默认打开方式。')
        if ($definition.DesktopOnly) {$readme=@("ZSDesk $version 桌面盒子独立版 — Windows x64",'','运行 ZSDesk.exe 启动桌面格子。','支持文件夹映射、格子标签页、拖放整理、预览、主题与独立登录启动。','安装版配置目录：%APPDATA%\ZSDesk-DesktopBox；与文件管理版和主题版分别保存。','外部文件夹使用系统资源管理器打开。','此版本不包含文件管理主窗口、全盘搜索和文件夹接管。')}
        if ($RoutingDir -and -not $definition.DesktopOnly) { $readme += '≡ → 系统集成 → 文件位置转发：选择应用并接入文件定位。' }
        if ($definition.Desktop -and -not $definition.DesktopOnly) { $readme += @('','桌面格子：ZSDesk.exe --desktop，或从主菜单启动。','支持文件夹映射、腾讯布局导入、悬停展开、分组和屏幕布局。') }
        if ($definition.Network) { $readme += @('','支持 SMB/UNC、系统 FTP；SFTP/SSH 地址需要 SSHFS-Win/WinFsp。') }
        if($definition.Themed){$readme+=@('','主题版支持亚克力、Mica 和纯色深浅主题；安装版配置独立存放在 AppData\Roaming\ZSDesk-Theme。')}
        elseif(-not $definition.DesktopOnly){$readme+=@('','安装版配置默认保存在用户 AppData\Roaming\ZSDesk。')}
        if(-not $definition.DesktopOnly){
        $readme += @('','≡ → 搜索：选择自带搜索或 Everything 搜索；新配置默认使用自带搜索，已有配置保留原来的选择。',
            '自带搜索使用共享的内存索引和本地快照；普通权限下遍历目录，管理员权限下使用只读 MFT 枚举。',
            '可用的 USN 日志用于增量更新；默认空闲 5 分钟保存快照并释放内存，再次搜索时恢复并补齐变更。',
            '开发和缓存目录内容默认不收录，可在搜索设置中开启；文件大小、修改时间索引和拼音首字母匹配默认关闭。',
            '使用外部 Everything：在搜索设置中选择自己安装的 Everything.exe 后执行搜索。')
        }
        $readme+=@('便携 ZIP 自带 portable.flag，配置自动保存到程序旁的 data 文件夹。移动时请复制整个目录；--profile-dir 可指定独立配置。','配置目录 → WebDAV 同步可手动上传或恢复收藏、界面设置和格子布局，默认关闭。','安装包与便携包不包含用户路径、桌面布局、搜索索引或系统接管记录。','源码与许可证：https://github.com/qiu7824/zsdesk')
        $readme -join "`r`n" | Set-Content -LiteralPath (Join-Path $stage '说明.txt') -Encoding utf8BOM
        $english=@("ZSDesk $version ($edition) — Windows x64",'',
            'Language: non-Chinese Windows systems use English by default.',
            'File manager: menu → Language. Application text switches immediately.',
            'File names and Windows Shell labels retain their original language.',
            'Run ZSDesk.exe. Ctrl+F searches files; Alt+P toggles the preview pane; Space opens quick preview.',
            'System integration: Open folders, drives and This PC by default works independently of Use tabbed file selection dialogs. In Excel, use File > Open > Browse or Ctrl+F12. Use Back to Excel Open for read-only and repair options.',
            'Run ZSDesk.exe --cleanup. Additional app caches and logs are opt-in and require manual selection.',
            'Under Layout, enable folder sizes below thumbnails, sort shortcuts, resolution sorting, folder pins or color labels.',
            'Under Tabs, enable Ctrl + left-click to open a folder in a new tab. Both new options are off by default.',
            'Right-click empty tab strip space for the Windows system menu. Under Tabs, you can change this to close the current tab.',
            'Sort search results by name, date modified or size. Changing the sort order returns to the first page of all matches.',
            'Click a category or a bookmarked folder icon, then hover to switch. Click a folder name to open it directly. Backspace returns to the previous level.',
            'Network share searches stay within the selected UNC folder or existing mapped network folder.',
            'Settings are preserved during updates. Exit ZSDesk before replacing portable files.',
            'Portable ZIPs include portable.flag and store settings in the adjacent data folder. Move the whole directory, or use --profile-dir for a separate profile.',
            'Source and licenses: https://github.com/qiu7824/zsdesk')
        if($definition.DesktopOnly){$english=@("ZSDesk $version Desktop Box — Windows x64",'',
            'Run ZSDesk.exe to start desktop fences. This edition does not include the file manager or search.',
            'The interface follows the Windows display language, using English on non-Chinese systems.',
            'Installed settings: %APPDATA%\ZSDesk-DesktopBox. Files and folders remain in their original locations.',
            'The portable ZIP stores its settings in the data folder beside ZSDesk.exe.',
            'Source and licenses: https://github.com/qiu7824/zsdesk')}
        $english -join "`r`n" | Set-Content -LiteralPath (Join-Path $stage 'README.en.txt') -Encoding utf8BOM
        if (-not $definition.DesktopOnly) {
            Add-Content -LiteralPath (Join-Path $stage '说明.txt') -Encoding utf8BOM -Value '安装器可分别启用网络、桌面格子和主题。各组件共用程序文件，设置保存在程序目录的 zsdesk-modules.ini。升级时保留该文件。'
            Add-Content -LiteralPath (Join-Path $stage 'README.en.txt') -Encoding utf8BOM -Value 'Setup can enable Network, Desktop and Themes independently. The shared payload stays installed. Keep zsdesk-modules.ini when updating.'
        }
        $files=[ordered]@{}
        foreach ($file in (Get-ChildItem -LiteralPath $stage -File -Recurse | Sort-Object FullName)) {
            if ($file.LastWriteTimeUtc.Year -lt 1980) { $file.LastWriteTimeUtc=[datetime]'1980-01-01T00:00:00Z' }
            $relative=$file.FullName.Substring($stage.Length+1).Replace('\','/')
            $files[$relative]=[ordered]@{bytes=$file.Length;sha256=(Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()}
        }
        $defaultSearchBackend=if($definition.DesktopOnly){$null}else{'native_ntfs'}
        $searchBackends=@();if(-not $definition.DesktopOnly){$searchBackends=@('native_ntfs','everything')}
        $manifest=[ordered]@{product='ZSDesk';version=$version;edition=$edition;edition_name=$definition.Name;platform='windows-x64';features=$definition.Features;desktop_only=[bool]$definition.DesktopOnly;
            search_engine=$null;search_default_backend=$defaultSearchBackend;search_backends=@($searchBackends);files=$files}
        $manifest.update_folder=$updateFolder
        Write-Json (Join-Path $stage 'manifest.json') $manifest
        if(@($files.Keys | Where-Object { $_ -like 'engines/everything/*' -or [IO.Path]::GetFileName($_) -match '^Everything(32|64)?\.(exe|dll|lng)$' }).Count) {throw 'External search engine found in release payload'}
        Assert-Payload $stage $manifest
        $zip=Join-Path $WorkDir "$name.zip"
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $compression=if([Enum]::IsDefined([IO.Compression.CompressionLevel],'SmallestSize')){
            [IO.Compression.CompressionLevel]::SmallestSize
        }else{[IO.Compression.CompressionLevel]::Optimal}
        [IO.Compression.ZipFile]::CreateFromDirectory($stage,$zip,$compression,$false)
        # Only a ZIP is portable. The installer and offline MSI consume the
        # unmodified staging tree and continue to use the installed profile.
        $archive=[IO.Compression.ZipFile]::Open($zip,[IO.Compression.ZipArchiveMode]::Update)
        try {
            if ($archive.GetEntry('portable.flag') -or (Test-Path -LiteralPath (Join-Path $stage 'portable.flag'))) { throw 'Unexpected portable marker in the installer payload' }
            [void]$archive.CreateEntry('portable.flag',[IO.Compression.CompressionLevel]::NoCompression)
        } finally { $archive.Dispose() }
        $archive=[IO.Compression.ZipFile]::OpenRead($zip)
        try {
            $marker=$archive.GetEntry('portable.flag')
            if (!$marker -or $marker.Length -ne 0 -or $archive.Entries.Count -ne $files.Count+2) { throw 'Invalid portable ZIP payload' }
        } finally { $archive.Dispose() }
        if ($InnoCompiler) {
            $arguments=@('/Qp',"/DSourceDir=$stage","/DOutputDir=$WorkDir","/DMyAppVersion=$version","/DEdition=$edition","/DEditionName=$($definition.Name)","/DHasDesktop=$([int]$definition.Desktop)",(Join-Path $root 'packaging\windows\zsdesk.iss'))
            & $InnoCompiler @arguments 1>(Join-Path $WorkDir "installer.$edition.current.log")
            if ($LASTEXITCODE -ne 0) { throw "Installer compiler failed for $edition" }
        }
        if ($edition -eq 'full' -and $CompactCompiler) {
            $compactWork = Join-Path $WorkDir 'compact-installer'
            & $CompactPython (Join-Path $root 'scripts\compact_offline.py') --payload $stage --work $compactWork --compiler $CompactCompiler
            if ($LASTEXITCODE -ne 0) { throw 'Compact offline installer build failed' }
            $compactName="$name-offline-setup.exe"
            $compactDestination=Join-Path $OutputDir $compactName
            Assert-ChildPath $compactDestination $OutputDir
            if(Test-Path -LiteralPath $compactDestination){throw "Existing compact installer retained: $compactDestination"}
            Move-Item -LiteralPath (Join-Path $compactWork $compactName) -Destination $compactDestination
        }
        # The completed payload moves only after its identity and every file hash pass.
        Assert-ChildPath $stage $WorkDir
        Assert-ChildPath $destination $OutputDir
        Move-Item -LiteralPath $stage -Destination $destination
        Move-Item -LiteralPath $zip -Destination "$destination.zip"
        if ($InnoCompiler) { Move-Item -LiteralPath (Join-Path $WorkDir "$name-setup.exe") -Destination (Join-Path $OutputDir "$name-setup.exe") }
        $state.state='verified';$state['ended']=[DateTimeOffset]::Now.ToString('o');$state['output']=$destination;$state['exe_sha256']=$files['ZSDesk.exe'].sha256
        Write-Json (Join-Path $WorkDir 'package-state.current.json') $state
        Write-Output "$name verified"
    }
    if ($InnoCompiler) {
        $assets=@(foreach ($edition in ($definitions.Keys | Sort-Object)) {
            foreach ($suffix in @('-setup.exe','.zip')) {
                $name="ZSDesk-$version-$edition-x64$suffix"
                $path=Join-Path $OutputDir $name
                if (Test-Path -LiteralPath $path -PathType Leaf) {
                    [ordered]@{name=$name;size=(Get-Item -LiteralPath $path).Length;sha256=(Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()}
                }
            }
        })
        if ($assets.Count -eq 2*$definitions.Count) {
            $compactName="ZSDesk-$version-full-x64-offline-setup.exe"
            $compact=Join-Path $OutputDir $compactName
            if(Test-Path -LiteralPath $compact -PathType Leaf){
                $assets+=@([ordered]@{name=$compactName;size=(Get-Item -LiteralPath $compact).Length;sha256=(Get-FileHash -LiteralPath $compact -Algorithm SHA256).Hash.ToLowerInvariant()})
            }
            $encoding=[Text.UTF8Encoding]::new($false)
            $sums=@($assets|ForEach-Object { "$($_.sha256)  $($_.name)" })
            [IO.File]::WriteAllLines((Join-Path $OutputDir 'SHA256SUMS.txt'),[string[]]$sums,$encoding)
            $feed=[ordered]@{format='zsdesk-update-v1';version=$version;files=$assets}
            [IO.File]::WriteAllText((Join-Path $OutputDir 'zsdesk-update.json'),($feed|ConvertTo-Json -Depth 5),$encoding)
        }
    }
} finally { $lock.Dispose() }
