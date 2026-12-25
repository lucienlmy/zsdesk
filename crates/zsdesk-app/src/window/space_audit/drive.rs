//! Drive selection is an explicit scope, never an exception in the folder validator.
//! Only rules constructed here are allowed to offer preselected file actions.
use super::review::{guarded, open_file, Stamp};
use super::*;
use std::{mem::size_of, os::windows::ffi::OsStrExt, sync::Arc, time::Instant};
use windows::Win32::{
    Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetLogicalDrives, GetVolumeInformationW,
        GetVolumeNameForVolumeMountPointW,
    },
    UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO},
};
#[path = "drive_rules.rs"]
mod catalog;
#[path = "chat.rs"]
pub(super) mod chat;
#[path = "drive_discovery.rs"]
mod discovery;
#[path = "jetbrains.rs"]
pub(super) mod jetbrains;
#[path = "recoverable.rs"]
pub(crate) mod recoverable;

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Disk {
    pub root: PathBuf,
    pub free: u64,
    pub total: u64,
    pub system: bool,
    pub serial: u32,
    guid: Vec<u16>,
}
pub(crate) fn root_letter(path: &Path) -> Option<u8> {
    let raw = path.as_os_str().encode_wide().collect::<Vec<_>>();
    if raw.len() != 3
        || raw[0] > 127
        || !(raw[0] as u8).is_ascii_alphabetic()
        || raw[1] != 58
        || !matches!(raw[2], 92 | 47)
    {
        return None;
    }
    Some((raw[0] as u8).to_ascii_uppercase())
}
pub(crate) fn disk(root: &Path) -> Option<Disk> {
    let letter = root_letter(root)?;
    let root = PathBuf::from(format!("{}:\\", char::from(letter)));
    let w = wide(&root);
    let ptr = PCWSTR(w.as_ptr());
    let mut serial = 0;
    let (mut free, mut total) = (0, 0);
    let mut guid = [0u16; 64];
    unsafe {
        if GetDriveTypeW(ptr) != 3 {
            return None;
        }
        GetVolumeInformationW(ptr, None, Some(&mut serial), None, None, None).ok()?;
        GetVolumeNameForVolumeMountPointW(ptr, &mut guid).ok()?;
        GetDiskFreeSpaceExW(ptr, Some(&mut free), Some(&mut total), None).ok()?;
    }
    let n = guid.iter().position(|x| *x == 0)?;
    if n == 0 || total == 0 {
        return None;
    }
    let system =
        env::var_os("SystemRoot").is_some_and(|p| key(Path::new(&p)).starts_with(key(&root)));
    Some(Disk {
        root,
        free,
        total,
        system,
        serial,
        guid: guid[..n].to_vec(),
    })
}
pub(crate) fn disks() -> Vec<Disk> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| disk(Path::new(&format!("{}:\\", char::from(b'A' + i)))))
        .collect()
}
impl Disk {
    pub fn same(&self, other: &Self) -> bool {
        self.serial == other.serial && self.guid == other.guid && self.root == other.root
    }
    pub fn valid(&self) -> bool {
        disk(&self.root).is_some_and(|v| self.same(&v))
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    extended: bool,
    root: PathBuf,
    label: &'static str,
    owners: &'static [&'static str],
    kind: Filter,
    depth: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    Temporary,
    Log,
    Web,
    Shaders,
    VsPackage,
    Setup,
    Dump,
    AdobeMedia,
    ObsLog,
    ObsCrash,
    CadRecovery,
    GradleLog,
    NugetHttp,
    DotNet,
    CMake,
    View,
    Icon,
    Packages,
    Spool,
}
impl Filter {
    fn actionable(self) -> bool {
        self.auto()
            || matches!(
                self,
                Self::Setup
                    | Self::Shaders
                    | Self::VsPackage
                    | Self::Dump
                    | Self::AdobeMedia
                    | Self::ObsLog
                    | Self::ObsCrash
                    | Self::GradleLog
                    | Self::NugetHttp
                    | Self::DotNet
                    | Self::CMake
            )
    }
    fn auto(self) -> bool {
        matches!(self, Self::Temporary | Self::Log | Self::Web)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    disk: Disk,
    scope: PathBuf,
    rule: Rule,
    recommended: bool,
    files: Vec<(PathBuf, Stamp)>,
}
impl Plan {
    pub(super) fn len(&self) -> usize {
        self.files.len()
    }
    pub(super) fn single_path(&self) -> Option<&Path> {
        match self.files.as_slice() {
            [(path, _)] => Some(path),
            _ => None,
        }
    }
    pub(super) fn entries(&self) -> Vec<(PathBuf, u64)> {
        self.files.iter().map(|(p, s)| (p.clone(), s.len)).collect()
    }
    pub(super) fn select(&self, chosen: &HashSet<PathBuf>) -> Option<(Self, Stamp)> {
        let files = self
            .files
            .iter()
            .filter(|(p, _)| chosen.contains(p))
            .cloned()
            .collect::<Vec<_>>();
        let stamp = files.first()?.1.clone();
        Some((
            Self {
                disk: self.disk.clone(),
                scope: self.scope.clone(),
                rule: self.rule.clone(),
                recommended: self.recommended,
                files,
            },
            stamp,
        ))
    }
    pub(super) fn warning(&self) -> Option<&'static str> {
        if self.recommended {
            return None;
        }
        Some(match self.rule.kind{
            Filter::VsPackage=>"请确认 Visual Studio 已安装完成，无待继续的安装、更新或修复。后续可能重新下载组件。",
            Filter::Shaders=>"首次重新运行应用或游戏可能因重建着色器而短暂卡顿。",
            Filter::Setup=>"旧安装包将被回收，请确认无需离线重装或回退到旧版本。",
            Filter::Log=>"仅回收旧日志，排查历史安装问题时可能需要这些记录。",
            Filter::Dump=>"旧崩溃转储用于排查故障。请确认不再需要调试或提交给开发者。",
            Filter::ObsLog | Filter::ObsCrash | Filter::GradleLog => "请确认无需保留这些故障排查记录。",
            Filter::AdobeMedia => "Adobe 将重新生成音频缓存，首次打开项目可能变慢。",
            Filter::NugetHttp => "下次还原 NuGet 包可能需要重新联网下载。",
            Filter::DotNet => "下次构建可能需要重新生成 .NET 中间缓存。",
            Filter::CMake => "请确认不再需要旧的 CMake 配置诊断日志。",
            _=>"旧网页缓存会在下次访问时重新下载。",
        })
    }
    pub(super) fn recommended(&self) -> bool {
        self.recommended
    }
}
fn inside(scope: &Path, p: &Path) -> bool {
    local(p) && key(p).starts_with(key(scope)) && key(scope) != key(p)
}
pub(super) fn blocked(p: &Path, rules: &Rules) -> bool {
    guarded(p, rules)
        || p.ancestors().any(|a| {
            matches!(
                name(a).as_str(),
                "云盘"
                    | "云文档"
                    | "同步盘"
                    | "onedrive"
                    | "dropbox"
                    | "icloud drive"
                    | "google drive"
                    | "wps cloud files"
                    | "恢复"
                    | "recovery"
                    | "自动备份"
                    | "草稿"
                    | "drafts"
                    | "draft"
                    | "com.lveditor.draft"
                    | "localhistory"
                    | "local history"
                    | "autosave"
                    | "archive"
                    | "appdata_backup"
                    | "filebackup"
                    | "chat history"
                    | "androidsdk"
                    | "workspacebackups"
            )
        })
}
fn eligible_root(scope: &Path, p: &Path, rules: &Rules) -> bool {
    inside(scope, p) && allowed(p, rules) && !blocked(p, rules)
}
fn protected_marker(p: &Path) -> bool {
    [
        ".git",
        "pyvenv.cfg",
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "conda-meta",
        ".zsdesk-keep",
    ]
    .iter()
    .any(|n| !matches!(fs::symlink_metadata(p.join(n)),Err(e) if e.kind()==io::ErrorKind::NotFound))
}
fn valid_parent(scope: &Path, spec: &Rule, p: &Path, rules: &Rules) -> bool {
    let Some(parent) = p.parent() else {
        return false;
    };
    let Ok(rel) = parent.strip_prefix(&spec.root) else {
        return false;
    };
    if !eligible_root(scope, parent, rules)
        || rel.components().count() > spec.depth
        || blocked(p, rules)
        || rules.blocked(p)
    {
        return false;
    }
    if !local(p) || review::pinned_file(p) {
        return false;
    }
    !parent
        .ancestors()
        .take_while(|d| d.starts_with(&spec.root))
        .any(protected_marker)
}
fn vs_payload(dir: &Path, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(dir) else {
        return false;
    };
    let Some(first) = rel.iter().next() else {
        return false;
    };
    let id = first.to_string_lossy().to_ascii_lowercase();
    let n = name(p);
    let component = id.starts_with("microsoft.")
        || id.starts_with("visualstudio.")
        || id.starts_with("winsdk")
        || id.starts_with("win11sdk_")
        || id.starts_with("win10sdk_");
    (2..=4).contains(&rel.components().count())
        && component
        && id
            .rsplit_once('.')
            .is_some_and(|(_, h)| h.len() == 20 && h.bytes().all(|x| x.is_ascii_hexdigit()))
        && [".vsix", ".msi", ".cab"].iter().any(|ext| n.ends_with(ext))
}
fn shader(dir: &Path, p: &Path) -> bool {
    let hex = |v: &str| v.bytes().all(|x| x.is_ascii_hexdigit());
    let n = name(p);
    match name(dir).as_str() {
        "dxcache" => {
            p.parent() == Some(dir)
                && n.strip_suffix(".nvph")
                    .is_some_and(|v| v.len() == 16 && hex(v))
        }
        "d3dscache" => {
            let Some(parent) = p.parent() else {
                return false;
            };
            let h = name(parent);
            let Some(id) = n.strip_suffix(".dxcache") else {
                return false;
            };
            let fields = id.split('-').collect::<Vec<_>>();
            parent.parent()==Some(dir) && (15..=16).contains(&h.len()) && hex(&h)
             && fields.len()==5 && fields.iter().zip([8,4,4,4,12]).all(|(s,n)|s.len()==n&&hex(s))
             && ["-wal","-shm","-journal"].iter().all(|suffix|matches!(fs::symlink_metadata(parent.join(format!("{n}{suffix}"))),Err(e)if e.kind()==io::ErrorKind::NotFound))
        }
        _ => false,
    }
}
fn within_rule(rule: &Rule, p: &Path) -> bool {
    match rule.kind {
        Filter::DotNet => {
            name(&rule.root) == "obj"
                && file(&rule.root, "project.assets.json")
                && file(&rule.root, "project.nuget.cache")
        }
        Filter::CMake => {
            name(&rule.root) == "cmakefiles"
                && rule
                    .root
                    .parent()
                    .is_some_and(|d| file(d, "CMakeCache.txt"))
                && (file(&rule.root, "cmake.check_cache")
                    || file(&rule.root, "TargetDirectories.txt"))
        }
        Filter::VsPackage => vs_payload(&rule.root, p),
        Filter::Shaders => shader(&rule.root, p),
        _ => true,
    }
}
fn payload_header(p: &Path, file: &fs::File, kind: Filter) -> bool {
    if kind == Filter::ObsCrash && name(p).ends_with(".dmp") {
        return payload_header(p, file, Filter::Dump);
    }
    if !matches!(kind, Filter::VsPackage | Filter::Setup | Filter::Dump) {
        return true;
    }
    use std::os::windows::fs::FileExt;
    let mut h = [0u8; 8];
    if file.seek_read(&mut h, 0).ok() != Some(h.len()) {
        return false;
    }
    match p
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "dmp" if kind == Filter::Dump => {
            h.starts_with(b"MDMP") && file.metadata().is_ok_and(|m| m.len() >= 32)
        }
        "exe" => h.starts_with(b"MZ"),
        "cab" => h.starts_with(b"MSCF"),
        "msi" => h == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1],
        "vsix" | "msix" | "msixbundle" => h.starts_with(b"PK\x03\x04"),
        _ => false,
    }
}
fn accepted(kind: Filter, p: &Path, m: &fs::Metadata, rules: &Rules) -> bool {
    if !m.is_file()
        || !regular(m)
        || m.len() == 0
        || m.file_attributes() & (0x7 | 0x200 | 0x4000) != 0
    {
        return false;
    }
    let Some(days) = m
        .modified()
        .ok()
        .and_then(|x| x.elapsed().ok())
        .map(|x| x.as_secs() / 86400)
    else {
        return false;
    };
    let n = name(p);
    let recent = u64::from(rules.recent_days).max(14);
    match kind {
        Filter::Log => days >= recent && rotated_log(&n) && !n.contains("crash"),
        Filter::Temporary => {
            days >= 7
                && !catalog::chat_process(&n)
                && (n.ends_with(".tmp") || n.ends_with(".temp"))
                && n.matches('.').count() == 1
                && ![
                    "~",
                    "wps",
                    "kso",
                    "qq",
                    "tim",
                    "wei",
                    "word",
                    "excel",
                    "office",
                    "backup",
                    "recover",
                    "autorecover",
                    "draft",
                    "未保存",
                ]
                .iter()
                .any(|s| n.starts_with(s))
        }
        Filter::Web => days >= recent && web_name(&n),
        Filter::Setup => days >= 30 && files::installer(p, m),
        Filter::VsPackage => days >= 1,
        Filter::Shaders => days >= 7,
        Filter::Dump => days >= recent.max(30) && n.ends_with(".dmp") && !catalog::chat_process(&n),
        Filter::AdobeMedia => {
            days >= recent.max(30) && (n.ends_with(".pek") || n.ends_with(".cfa"))
        }
        Filter::ObsLog => days >= recent && obs_timestamp(&n),
        Filter::ObsCrash => {
            days >= recent.max(30)
                && (n.strip_prefix("crash ").is_some_and(obs_timestamp) || n.ends_with(".dmp"))
        }
        Filter::CadRecovery => files::recovery_file(p),
        Filter::GradleLog => {
            days >= recent
                && n.strip_prefix("daemon-")
                    .and_then(|v| v.strip_suffix(".out.log"))
                    .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        }
        Filter::NugetHttp => {
            days >= recent.max(30)
                && n.ends_with(".dat")
                && ["nupkg_", "list_", "registration_", "service_index", "vuln_"]
                    .iter()
                    .any(|prefix| n.starts_with(prefix))
        }
        Filter::DotNet => {
            days >= recent.max(30)
                && [".csproj.", ".fsproj.", ".vbproj."]
                    .iter()
                    .any(|s| n.contains(s))
                && [
                    ".corecompileinputs.cache",
                    ".assemblyinfoinputs.cache",
                    ".assemblyreference.cache",
                ]
                .iter()
                .any(|s| n.ends_with(s))
        }
        Filter::CMake => {
            days >= recent.max(30)
                && matches!(
                    n.as_str(),
                    "cmakeerror.log" | "cmakeoutput.log" | "cmakeconfigurelog.yaml"
                )
        }
        Filter::Icon => {
            n.ends_with(".db") && (n.starts_with("thumbcache_") || n.starts_with("iconcache_"))
        }
        Filter::Spool => n.ends_with(".tmp") && days >= 30,
        Filter::View | Filter::Packages => true,
    }
}
fn obs_timestamp(n: &str) -> bool {
    let Some(stem) = n.strip_suffix(".txt") else {
        return false;
    };
    stem.len() == 19
        && stem.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 => b == b'-',
            10 => b == b' ',
            _ => b.is_ascii_digit(),
        })
}
fn rotated_log(n: &str) -> bool {
    let name = n.strip_suffix(".gz").unwrap_or(n);
    name.ends_with(".log")
        || name.ends_with(".log.old")
        || name.rsplit_once(".log.").is_some_and(|(base, suffix)| {
            !base.is_empty()
                && (1..=3).contains(&suffix.len())
                && suffix.bytes().all(|v| v.is_ascii_digit())
        })
}
fn web_name(n: &str) -> bool {
    if matches!(
        n,
        "index" | "the-real-index" | "data_0" | "data_1" | "data_2" | "data_3"
    ) {
        return true;
    }
    let hex = |v: &str| v.bytes().all(|b| b.is_ascii_hexdigit());
    n.strip_prefix("f_")
        .is_some_and(|s| (6..=16).contains(&s.len()) && hex(s))
        || n.split_once('_').is_some_and(|(a, b)| {
            a.len() == 16
                && hex(a)
                && (b == "s" || (!b.is_empty() && b.bytes().all(|x| x.is_ascii_digit())))
        })
}
fn busy(rule: &Rule, running: Option<&HashSet<String>>) -> bool {
    if matches!(rule.kind, Filter::VsPackage | Filter::Setup)
        && running.is_none_or(|ps| {
            ps.iter()
                .any(|s| catalog::INSTALLERS.iter().any(|owner| s.starts_with(owner)))
        })
    {
        return true;
    }
    !rule.owners.is_empty()
        && running.is_none_or(|ps| {
            rule.owners
                .iter()
                .any(|prefix| ps.iter().any(|s| s.starts_with(prefix)))
        })
}
fn inventory(
    rule: &Rule,
    scope: &Path,
    disk: &Disk,
    rules: &Rules,
    live: Option<&HashSet<String>>,
    stop: &AtomicBool,
    stats: &mut Stats,
    remaining: &mut usize,
) -> Option<Item> {
    let root = &rule.root;
    if !inside(scope, root) || blocked(root, rules) || !allowed(root, rules) {
        return None;
    }
    let mut todo = vec![(root.clone(), 0usize)];
    let mut latest = 0;
    let mut recent = false;
    let mut all_valid = true;
    let mut rows = Vec::new();
    let mut bytes = 0u64;
    let mut count = 0;
    let mut sample = None;
    let mut largest = 0;
    let active = rule.kind.actionable() && busy(rule, live);
    while let Some((dir, depth)) = todo.pop() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if !plain_dir(&dir)
            || held(&dir)
            || rules.blocked(&dir)
            || blocked(&dir, rules)
            || protected_marker(&dir)
        {
            stats.skipped += 1;
            all_valid = false;
            continue;
        }
        stats.scanned += 1;
        let Ok(iter) = fs::read_dir(&dir) else {
            stats.skipped += 1;
            all_valid = false;
            continue;
        };
        for entry in iter {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if *remaining == 0 {
                stats.limited = true;
                return None;
            }
            *remaining -= 1;
            let Ok(entry) = entry else {
                stats.skipped += 1;
                all_valid = false;
                continue;
            };
            let Ok(m) = entry.metadata() else {
                stats.skipped += 1;
                all_valid = false;
                continue;
            };
            let p = entry.path();
            let icon = rule.kind == Filter::Icon && m.is_file();
            if !regular(&m)
                || (if icon {
                    rules.excluded(&p)
                } else {
                    rules.blocked(&p)
                })
                || blocked(&p, rules)
            {
                all_valid = false;
                continue;
            }
            if m.is_dir() {
                if rule.kind == Filter::View
                    && rule.label == "剪映缓存"
                    && rules.extended_apps
                    && rules.user_caches
                    && depth == 0
                    && name(&p) == "cache_data"
                {
                    continue;
                }
                if depth < rule.depth && todo.len() < 4096 {
                    todo.push((p, depth + 1));
                } else if rule.kind == Filter::Web {
                    all_valid = false;
                }
                continue;
            }
            if !within_rule(rule, &p) || !accepted(rule.kind, &p, &m, rules) {
                if rule.kind == Filter::Web && m.len() > 0 {
                    recent = true;
                    if !web_name(&name(&p)) {
                        all_valid = false;
                    }
                }
                continue;
            }
            // Explorer often keeps the thumbnail database open. Count directory
            // metadata only, without acquiring a file handle or a recycle plan.
            if !rule.kind.actionable() {
                if m.len() > largest {
                    largest = m.len();
                    sample = Some(p);
                }
                let age = m.modified().ok()?.elapsed().ok()?.as_secs() / 86400;
                latest = if count == 0 { age } else { latest.min(age) };
                count += 1;
                bytes = bytes.checked_add(m.len())?;
                continue;
            }
            if !valid_parent(scope, rule, &p, rules) {
                all_valid = false;
                continue;
            }
            let Ok((_file, stamp)) = open_file(&p, false) else {
                stats.skipped += 1;
                all_valid = false;
                continue;
            };
            if !payload_header(&p, &_file, rule.kind)
                || stamp.volume != disk.serial
                || stamp.len != m.len()
                || m.modified().ok() != Some(stamp.time)
            {
                stats.skipped += 1;
                all_valid = false;
                continue;
            }
            if stamp.len > largest {
                sample = Some(p.clone());
                largest = stamp.len;
            }
            let age = stamp.time.elapsed().ok()?.as_secs() / 86400;
            latest = if count == 0 { age } else { latest.min(age) };
            count += 1;
            bytes = bytes.checked_add(stamp.len)?;
            if !active {
                if rows.len() >= 12_000 {
                    stats.limited = true;
                    return None;
                }
                rows.push((p, stamp));
            }
        }
    }
    let mut sample = sample?;
    let mut suggested = rule.kind.auto() && !rule.extended;
    if rule.kind == Filter::Log
        && name(&rule.root) == "_logs"
        && live.is_none_or(|p| p.contains("node.exe"))
    {
        suggested = false;
    }
    // Mixed-age web caches may offer old payloads individually, never the
    // current index, open files or unrecognized content.
    if rule.kind == Filter::Web && all_valid && recent && !active {
        rows.retain(|(p, _)| {
            let n = name(p);
            n.starts_with("f_")
                || n.split_once('_')
                    .is_some_and(|(prefix, _)| prefix.len() == 16)
        });
        suggested = false;
        if !rows.is_empty() {
            count = rows.len() as u64;
            bytes = rows.iter().map(|(_, s)| s.len).sum();
            sample = rows.iter().max_by_key(|(_, s)| s.len)?.0.clone();
        }
    }
    let selectable = rule.kind.actionable()
        && !active
        && !rows.is_empty()
        && (rule.kind != Filter::Web || all_valid);
    let advice = if active {
        "程序在用，保留"
    } else if selectable && suggested {
        "推荐清理"
    } else if selectable {
        match rule.kind {
            Filter::Shaders => "重建时可能短暂卡顿",
            Filter::Setup => "请确认无需离线重装",
            Filter::VsPackage => "请确认安装、更新和修复已结束",
            Filter::Log => "仅回收过期的应用日志",
            Filter::Dump => "确认无需排查崩溃后再选",
            Filter::ObsLog | Filter::ObsCrash | Filter::GradleLog => "请确认无需排查故障",
            Filter::AdobeMedia => "重新打开项目时需生成缓存",
            Filter::NugetHttp => "还原依赖时可能需联网",
            Filter::DotNet => "下次构建需重新生成",
            Filter::CMake => "请确认无需旧配置日志",
            _ => "仅旧网页缓存，保留近期文件",
        }
    } else {
        match rule.kind {
            Filter::Web => "近期活动或内容混合，保留",
            Filter::Setup => "安装包，请核对",
            Filter::Dump => "诊断文件，保留",
            Filter::Icon => "由 Windows 管理",
            Filter::CadRecovery => "可能用于恢复，仅提示",
            Filter::Packages => "按原工具管理",
            _ => "仅查看，手动核对",
        }
    };
    let action = if selectable {
        let plan = Plan {
            scope: scope.into(),
            disk: disk.clone(),
            rule: rule.clone(),
            recommended: suggested,
            files: rows,
        };
        Some(review::batch(
            root.clone(),
            plan.files[0].1.clone(),
            Arc::new(plan),
        ))
    } else {
        None
    };
    Some(Item {
        path: if rule.kind == Filter::CadRecovery {
            sample.clone()
        } else {
            root.clone()
        },
        sample,
        bytes,
        count,
        days: latest,
        kind: rule.label.to_string(),
        advice,
        review: Some(Review {
            detail: format!(
                "{} 个文件  ·  最近写入 {} 天前  ·  {}",
                count, latest, advice
            ),
            other: None,
            action,
            inspection: if rule.kind == Filter::Icon && disk.system {
                Inspection::Windows
            } else if rule.kind == Filter::CadRecovery {
                Inspection::CadRecovery
            } else {
                Inspection::Ordinary
            },
        }),
    })
}
pub(super) fn apply_plan(
    plan: &Plan,
    profile: &Path,
    stop: &AtomicBool,
    mut recycle: impl FnMut(&Path) -> Result<()>,
    mut progress: impl FnMut(usize, usize),
) -> (usize, usize, Option<String>, u64) {
    let mut ok = 0;
    let mut moved = 0u64;
    let mut failed = 0;
    let mut error = None;
    let mut last = None;
    let spec = &plan.rule;
    let mut live = None;
    if spec.extended
        && !(super::extended_apps(profile) && Rules::read(profile).is_ok_and(|r| r.user_caches))
    {
        return (
            0,
            plan.files.len(),
            Some("扩展应用规则已关闭，请重新扫描".into()),
            0,
        );
    }
    // Installation payloads are offered only for a verified temp container.
    // Re-check its signature and inactivity once before the first file.
    if spec.kind == Filter::VsPackage
        && !Rules::read(profile).is_ok_and(|r| catalog::vs_container(&spec.root, &r))
    {
        return (
            0,
            plan.files.len(),
            Some("安装目录已变化或仍有活动".into()),
            0,
        );
    }
    for (path, stamp) in &plan.files {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let result = (|| -> Result<()> {
            if last.is_none_or(|t: Instant| t.elapsed().as_millis() >= 250) {
                ensure!(plan.disk.valid(), "磁盘已变化");
                live = catalog::processes();
                last = Some(Instant::now());
            }
            let rules = &Rules::read(profile)?;
            ensure!(
                !held(&plan.scope) && !blocked(&plan.scope, rules),
                "已添加磁盘保护标记"
            );
            ensure!(
                spec.kind.actionable() && !busy(spec, live.as_ref()),
                "应用已启动或无法核实占用"
            );
            ensure!(
                valid_parent(&plan.scope, spec, path, rules) && stamp.volume == plan.disk.serial,
                "目录受保护或磁盘已变化"
            );
            let (file, current) = open_file(path, true)?;
            ensure!(
                &current == stamp
                    && within_rule(spec, path)
                    && payload_header(path, &file, spec.kind)
                    && accepted(spec.kind, path, &file.metadata()?, rules),
                "文件已变化，请重新扫描"
            );
            ensure!(
                !stop.load(Ordering::Acquire)
                    && valid_parent(&plan.scope, spec, path, rules)
                    && open_file(path, true)?.1 == current,
                "文件身份已变化"
            );
            recycle(path)?;
            drop(file);
            Ok(())
        })();
        if let Err(e) = result {
            failed += 1;
            error = Some(format!("{}  ·  {e:#}", path.display()));
        } else {
            ok += 1;
            moved = moved.saturating_add(stamp.len);
        }
        if (ok + failed) % 16 == 0 {
            progress(ok, failed);
        }
    }
    if stop.load(Ordering::Acquire) && ok + failed < plan.files.len() {
        failed = plan.files.len() - ok;
        error = Some("已停止，剩余文件未处理".into());
    }
    (ok, failed, error, moved)
}

fn volume_tag(root: &Path) -> Option<Disk> {
    let letter = match root.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(d) => d,
            _ => return None,
        },
        _ => return None,
    };
    disk(Path::new(&format!("{}:\\", char::from(letter))))
}
// The separate "System and apps" page is an inventory only. Reuse the
// drive filters without exposing its recycle plans to that page.
pub(super) fn application_overview(
    rules: &Rules,
    stop: &AtomicBool,
    stats: &mut Stats,
    budget: &mut usize,
    emit: &mut impl FnMut(Event) -> bool,
) -> bool {
    let windows = env_path("SystemRoot");
    let local = dirs::data_local_dir();
    let roam = dirs::data_dir();
    let mut seen = HashSet::new();
    for base in [windows.as_ref(), local.as_ref(), roam.as_ref()]
        .into_iter()
        .flatten()
    {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let Some(d) = volume_tag(base) else {
            continue;
        };
        if !seen.insert(d.root.clone()) || held(&d.root) || rules.blocked(&d.root) {
            continue;
        }
        if !discovery::system_files(&d, windows.clone(), rules, stop, stats, emit) {
            return false;
        }
        if !(rules.extended_apps && rules.user_caches) {
            continue;
        }
        for rule in catalog::extra_rules(&d.root, rules, local.as_deref(), roam.as_deref()) {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            if let Some(mut row) = inventory(&rule, &d.root, &d, rules, None, stop, stats, budget) {
                row.review = None;
                row.advice = "仅统计，选盘后核对";
                if !emit(Event::Hit(row)) {
                    return false;
                }
            }
        }
    }
    true
}
pub(super) fn run(
    root: &Path,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    let drive = disk(root).context("请选择可用的本地固定磁盘")?;
    execute(&drive, &drive.root, false, rules, stop, emit)
}
pub(super) fn example(
    root: &Path,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    ensure!(
        bundled_demo(root) && allowed(root, rules),
        "未找到此程序的体验样例"
    );
    let drive = volume_tag(root).context("样例不在本地固定磁盘")?;
    execute(&drive, root, true, rules, stop, emit)
}
fn execute(
    drive: &Disk,
    scope: &Path,
    example: bool,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    ensure!(
        drive.valid() && (!example && scope == drive.root || example && inside(&drive.root, scope)),
        "磁盘已变化"
    );
    ensure!(
        !held(scope) && !rules.blocked(scope) && !blocked(scope, rules),
        "该位置已设置保护或排除"
    );
    let mut stats = Stats::default();
    let mut rows = HashSet::new();
    let mut count = 0;
    let mut publish = |event: Event| {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        if let Event::Hit(ref x) = event {
            if !inside(scope, &x.path)
                || !inside(scope, &x.sample)
                || x.review
                    .as_ref()
                    .and_then(|r| r.other.as_ref())
                    .is_some_and(|p| !inside(scope, p))
            {
                return true;
            }
            if !rows.insert(key(&x.path)) {
                return true;
            }
            if count >= MAX_ROWS {
                return true;
            }
            count += 1;
        }
        emit(event)
    };
    if !publish(Event::Stage(Mode::Applications)) {
        return Ok(());
    }
    let live = catalog::processes();
    let mut budget = 250_000;
    let mut paths = HashSet::new();
    for (i, rule) in catalog::definitions(scope, rules, example)
        .into_iter()
        .enumerate()
    {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if !paths.insert((key(&rule.root), rule.kind == Filter::CadRecovery)) {
            continue;
        }
        if i % 4 == 0 && !publish(Event::Progress(i + 1)) {
            return Ok(());
        }
        if let Some(row) = inventory(
            &rule,
            scope,
            drive,
            rules,
            live.as_ref(),
            stop,
            &mut stats,
            &mut budget,
        ) {
            if !publish(Event::Hit(row)) {
                break;
            }
        }
    }
    if !example {
        if !discovery::system(drive, rules, stop, &mut stats, &mut publish) {
            return Ok(());
        }
        if rules.user_caches && !chat::scan(scope, rules, stop, &mut stats, &mut publish) {
            return Ok(());
        }
    }
    let (file_roots, dev_roots) = discovery::roots(scope, rules, example);
    // A size-only hint must not mask a verified duplicate/ZIP action.
    let mut large_hints = Vec::new();
    if !example {
        if !publish(Event::Stage(Mode::Development)) {
            return Ok(());
        }
        discovery::development(
            drive,
            scope,
            rules,
            dev_roots,
            stop,
            &mut stats,
            &mut |event| match event {
                Event::Hit(row) if row.review.is_none() => {
                    if large_hints.len() < MAX_ROWS {
                        large_hints.push(row);
                    }
                    !stop.load(Ordering::Acquire)
                }
                event => publish(event),
            },
        )?;
    }
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut collect = |ev| match ev {
        Event::Done(s) => {
            stats.scanned += s.scanned;
            stats.skipped += s.skipped;
            stats.limited |= s.limited;
            true
        }
        Event::Hit(mut row) => {
            if let Some(rev) = row.review.as_mut() {
                if blocked(&row.path, rules)
                    || rev.other.as_ref().is_some_and(|p| blocked(p, rules))
                {
                    rev.action = None;
                    row.advice = "保护目录，保留";
                }
            }
            publish(Event::Hit(row))
        }
        e => publish(e),
    };
    if !file_roots.is_empty() {
        super::smart_roots(scope, rules, Some(&file_roots), stop, &mut collect)?;
    }
    for mut row in large_hints {
        if let Some(action) = installer_action(&row, scope, drive, rules, live.as_ref()) {
            row.kind = "下载目录中的旧安装包".into();
            row.advice = "请确认无需离线重装";
            row.review = Some(Review {
                detail: "满 30 天的安装包，回收后可能需要重新下载。".into(),
                other: None,
                action: Some(action),
                ..Default::default()
            });
        }
        if !publish(Event::Hit(row)) {
            return Ok(());
        }
    }
    if !stop.load(Ordering::Acquire) {
        ensure!(drive.valid(), "磁盘已更换，结果已作废");
        stats.limited |= count >= MAX_ROWS;
        emit(Event::Done(stats));
    }
    Ok(())
}
pub(crate) fn summary_root(p: &Path) -> bool {
    root_letter(p).is_some()
}
pub(crate) fn token(p: &Path) -> Option<Disk> {
    volume_tag(p)
}
pub(super) fn start_queue(
    root: &Path,
    roots: Option<&[PathBuf]>,
    rules: &Rules,
) -> VecDeque<(PathBuf, u8)> {
    match roots {
        None => VecDeque::from([(root.to_owned(), 0)]),
        Some(list) => list
            .iter()
            .filter(|p| {
                (**p == root && bundled_demo(p) || inside(root, p))
                    && review::safe_root(p, rules)
                    && !blocked(p, rules)
            })
            .map(|p| (p.clone(), 0))
            .collect(),
    }
}
#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;

fn installer_action(
    row: &Item,
    scope: &Path,
    disk: &Disk,
    rules: &Rules,
    live: Option<&HashSet<String>>,
) -> Option<Action> {
    let p = &row.path;
    let dir = p.parent()?;
    if ![
        dirs::download_dir(),
        Some(scope.join("Downloads")),
        Some(scope.join("下载")),
    ]
    .into_iter()
    .flatten()
    .any(|root| key(dir) == key(&root))
        || !review::safe_root(dir, rules)
        || row.days < 30
        || !files::installer(p, &fs::symlink_metadata(p).ok()?)
    {
        return None;
    }
    let rule = Rule {
        extended: false,
        root: dir.to_owned(),
        label: "旧安装包",
        owners: catalog::INSTALLERS,
        kind: Filter::Setup,
        depth: 0,
    };
    if busy(&rule, live) || !valid_parent(scope, &rule, p, rules) {
        return None;
    }
    let (f, stamp) = open_file(p, false).ok()?;
    if stamp.len != row.bytes
        || stamp.volume != disk.serial
        || !accepted(rule.kind, p, &f.metadata().ok()?, rules)
        || !payload_header(p, &f, rule.kind)
    {
        return None;
    }
    let plan = Plan {
        disk: disk.clone(),
        scope: scope.to_owned(),
        rule,
        files: vec![(p.clone(), stamp.clone())],
        recommended: false,
    };
    Some(review::batch(p.clone(), stamp, Arc::new(plan)))
}
