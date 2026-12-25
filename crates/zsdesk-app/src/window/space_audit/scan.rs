//! Read-only discovery. Markers are metadata probes, never commands or deletion patterns.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    collections::{HashSet, VecDeque},
    env, fs, io,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};
use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDriveTypeW};
use zsdesk_core::i18n::text as tr;

#[path = "drive.rs"]
pub(crate) mod drive;
#[path = "audit_files.rs"]
mod files;
#[path = "review.rs"]
mod review;
use review::Review;
pub(super) use review::{apply_choice, Action, Inspection};
const SKIP_ATTRIBUTES: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000; // reparse, offline, recall
const MAX_ROOTS: usize = 40;
const MAX_DIRS: usize = 20_000;
const MAX_ROWS: usize = 2_000;
const MAX_ENTRIES: usize = 2_000_000;

#[derive(Clone, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Custom {
    label: String,
    directory: String,
    marker: String,
}
#[derive(Clone, Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
struct Rules {
    version: u8,
    roots: Vec<PathBuf>,
    exclude: Vec<PathBuf>,
    depth: u8,
    recent_days: u16,
    user_caches: bool,
    #[serde(skip)]
    extended_apps: bool,
    custom: Vec<Custom>,
    keep_versions: usize,
    protect: Vec<PathBuf>,
    version_labels: Vec<String>,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            version: 1,
            roots: vec![],
            exclude: vec![],
            depth: 3,
            recent_days: 14,
            user_caches: true,
            extended_apps: false,
            custom: vec![],
            keep_versions: 3,
            protect: vec![],
            version_labels: vec![],
        }
    }
}
fn simple(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 120
        && !s.ends_with(['.', ' '])
        && !s
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
}
fn local(p: &Path) -> bool {
    let mut parts = p.components();
    matches!(parts.next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_))) &&
        matches!(parts.next(),Some(Component::RootDir)) && p.file_name().is_some() &&
        parts.all(|c|matches!(c,Component::Normal(n) if n.to_str().is_some_and(|s|!s.ends_with(['.',' '])&&!s.contains(':'))))
}
impl Rules {
    fn read(profile: &Path) -> Result<Self> {
        let path = profile.with_file_name("cleanup-rules.json");
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result?,
        };
        ensure!(
            regular(&meta) && meta.is_file() && meta.len() <= 65536,
            "{}",
            tr("规则文件必须是 64 KiB 以内的本地普通文件")
        );
        let bytes = fs::read(path)?;
        Self::parse(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
    }
    fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r: Self = serde_json::from_slice(bytes).context("cleanup-rules.json")?;
        ensure!(
            r.version == 1
                && r.depth <= 6
                && (1..=3650).contains(&r.recent_days)
                && (1..=20).contains(&r.keep_versions)
                && r.protect.len() <= 128
                && r.version_labels.len() <= 60
                && r.version_labels
                    .iter()
                    .all(|s| simple(s) && s.chars().count() <= 24)
                && r.roots.len() <= MAX_ROOTS
                && r.exclude.len() <= 128
                && r.custom.len() <= 40
                && r.roots
                    .iter()
                    .chain(&r.exclude)
                    .chain(&r.protect)
                    .all(|p| local(p))
                && r.custom.iter().all(|c| simple(&c.directory)
                    && simple(&c.marker)
                    && !c.label.trim().is_empty()
                    && c.label.chars().count() <= 28
                    && !c.label.chars().any(char::is_control)),
            "{}",
            tr("请检查 cleanup-rules.json 的版本、路径、深度和标记")
        );
        r.protect = r.protect.iter().map(|p| key(p)).collect();
        r.exclude = r.exclude.iter().map(|p| key(p)).collect();
        Ok(r)
    }
    fn blocked(&self, p: &Path) -> bool {
        forbidden(p) || database(p) || self.excluded(p)
    }
    fn excluded(&self, p: &Path) -> bool {
        !self.exclude.is_empty() && {
            let k = key(p);
            self.exclude.iter().any(|x| k.starts_with(x))
        }
    }
}
fn key(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}
fn name(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}
// Stop before opening files (including during duplicate/ZIP comparison).
fn database(p: &Path) -> bool {
    let n = name(p);
    matches!(
        n.as_str(),
        "db" | "db_storage"
            | "database"
            | "databases"
            | "leveldb"
            | "indexeddb"
            | "local storage"
            | "session storage"
            | "msgdb"
            | "sqlite"
            | "cookies"
            | "history"
            | "login data"
            | "web data"
            | "current"
            | "lock"
    ) || n.starts_with("manifest-")
        || n.ends_with(".leveldb")
        || n.ends_with(".indexeddb")
        || n.strip_suffix(".log")
            .is_some_and(|v| v.len() >= 6 && v.bytes().all(|b| b.is_ascii_digit()))
        || n.split('.').skip(1).any(|s| {
            matches!(
                s.split('-').next().unwrap_or(""),
                "db" | "db3"
                    | "sqlite"
                    | "sqlite3"
                    | "sqlitedb"
                    | "dbcrypt"
                    | "mdb"
                    | "accdb"
                    | "edb"
                    | "ldb"
                    | "sst"
                    | "dbx"
                    | "dbwc"
                    | "wal"
                    | "shm"
                    | "sqlite2"
                    | "mdf"
                    | "ldf"
                    | "dbstore"
            )
        })
}
fn chat_storage(p: &Path) -> bool {
    matches!(
        name(p).as_str(),
        "wechat files"
            | "weixin files"
            | "xwechat_files"
            | "tencent files"
            | "wxwork"
            | "dingtalk"
            | "dingtalk files"
            | "dingding"
            | "钉钉"
            | "飞书"
            | "feishu"
            | "lark"
            | "larksuite"
            | "feishu files"
            | "lark files"
            | "wechat"
            | "xwechat"
            | "qq"
            | "qqnt"
            | "nt_qq"
    )
}
fn forbidden(p: &Path) -> bool {
    (name(p) == "windows" && p.parent().is_some_and(|p| p.file_name().is_none()))
        || matches!(
            name(p).as_str(),
            ".git"
                | ".svn"
                | ".hg"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".codex"
                | "$recycle.bin"
                | "system volume information"
                | "windows.old"
                | "driverstore"
                | "program files"
                | "program files (x86)"
                | "wps cloud files"
                | "wechat files"
                | "weixin files"
                | "xwechat_files"
                | "tencent files"
                | "onedrive"
                | "云盘"
                | "云文档"
                | "同步盘"
                | "dropbox"
                | "icloud drive"
                | "google drive"
                | "releases"
                | "backups"
        )
}
fn regular(m: &fs::Metadata) -> bool {
    m.file_attributes() & SKIP_ATTRIBUTES == 0
}
fn plain_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| regular(&m) && m.is_dir())
}
fn file(p: &Path, s: &str) -> bool {
    fs::symlink_metadata(p.join(s)).is_ok_and(|m| regular(&m) && m.is_file())
}
fn held(p: &Path) -> bool {
    !matches!(fs::symlink_metadata(p.join(".zsdesk-keep")),Err(e) if e.kind()==io::ErrorKind::NotFound)
}
// Check each component before probing the next. Never canonicalize through a junction.
// The bundled demo may live next to the portable executable under releases/.
fn bundled_demo(path: &Path) -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("体验样例")))
        .is_some_and(|demo| path.starts_with(demo))
}
fn allowed(root: &Path, rules: &Rules) -> bool {
    checked_path(root, rules, None)
}
// Only the metadata-only attachment reader may enter a known chat container.
// Exclusions, keep markers and component-by-component link checks still apply.
fn checked_path(root: &Path, rules: &Rules, container: Option<&Path>) -> bool {
    if !local(root) {
        return false;
    }
    let Some(Component::Prefix(p)) = root.components().next() else {
        return false;
    };
    let Prefix::Disk(drive) = p.kind() else {
        return false;
    };
    let letter = [drive as u16, 58, 92, 0];
    if unsafe { GetDriveTypeW(PCWSTR(letter.as_ptr())) } != 3 {
        return false;
    }
    let demo = bundled_demo(root);
    let mut part = PathBuf::new();
    for c in root.components() {
        part.push(c);
        if matches!(c, Component::Normal(_)) {
            let blocked = rules.blocked(&part)
                && !((demo && name(&part) == "releases"
                    || container == Some(part.as_path()) && chat_storage(&part))
                    && !rules.excluded(&part));
            if blocked || !plain_dir(&part) || held(&part) {
                return false;
            }
        }
    }
    true
}

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub path: PathBuf,
    pub kind: String,
    pub advice: &'static str,
    pub bytes: u64,
    pub days: u64,
    pub count: u64,
    pub sample: PathBuf,
    pub review: Option<Review>,
}
impl Item {
    pub(super) fn is_attachment(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|r| matches!(r.inspection, Inspection::Attachments(_)))
    }
    pub(super) fn windows_cleanup(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|r| matches!(r.inspection, Inspection::Windows))
    }
}
struct Candidate {
    path: PathBuf,
    kind: String,
    advice: &'static str,
    marker: Option<String>,
}
#[derive(Default, Debug)]
pub(super) struct Stats {
    pub skipped: usize,
    pub limited: bool,
    pub scanned: usize,
}
pub(super) enum Event {
    Stage(Mode),
    Progress(usize),
    Hit(Item),
    Done(Stats),
    RecycleProgress(usize, usize),
    Settled(PathBuf, usize, usize, Option<String>, u64),
    BatchDone,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Drive,
    Example,
    Smart,
    Development,
    Current,
    Applications,
    Duplicates,
    Zip,
    Versions,
}
#[derive(Clone, Copy)]
struct Kind(&'static str, &'static str);
const CARGO: Kind = Kind("Rust 构建目录", "按项目和用途核对");
const PYTHON: Kind = Kind("Python 虚拟环境", "保留环境");
const TOOL: &str = "交给对应工具管理";
const KEEP: &str = "保留共享依赖";
const REVIEW: &str = "核对后可重建";
fn env_path(var: &str) -> Option<PathBuf> {
    env::var_os(var).map(PathBuf::from).filter(|p| local(p))
}
fn same_env(p: &Path, v: &str) -> bool {
    env_path(v).is_some_and(|q| key(&q) == key(p))
}

fn known_roots(scope: Option<&Path>, rules: &Rules) -> Vec<(PathBuf, Option<Kind>)> {
    let mut roots = Vec::new();
    let home = dirs::home_dir();
    let local = dirs::data_local_dir();
    let mut add = |var: &str, base: Option<&Path>, rel: &str, sub: &str, kind: Option<Kind>| {
        if let Some(path) = env_path(var).or_else(|| base.map(|p| p.join(rel))) {
            let path = if sub.is_empty() { path } else { path.join(sub) };
            roots.push((path, kind));
        }
    };
    for var in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
    ] {
        add(var, None, "", "", None);
    }
    add(
        "CARGO_HOME",
        home.as_deref(),
        ".cargo",
        "registry",
        Some(Kind("Cargo 依赖仓库", KEEP)),
    );
    add(
        "CARGO_HOME",
        home.as_deref(),
        ".cargo",
        "git",
        Some(Kind("Cargo Git 依赖", KEEP)),
    );
    add(
        "RUSTUP_HOME",
        home.as_deref(),
        ".rustup",
        "toolchains",
        Some(Kind("Rust 工具链", TOOL)),
    );
    add(
        "PIP_CACHE_DIR",
        local.as_deref(),
        "pip/cache",
        "",
        Some(Kind("pip 缓存", TOOL)),
    );
    add(
        "UV_CACHE_DIR",
        local.as_deref(),
        "uv/cache",
        "",
        Some(Kind("uv 缓存", TOOL)),
    );
    add(
        "NPM_CONFIG_CACHE",
        local.as_deref(),
        "npm-cache",
        "_cacache",
        Some(Kind("npm 缓存", TOOL)),
    );
    add(
        "GRADLE_USER_HOME",
        home.as_deref(),
        ".gradle",
        "caches",
        Some(Kind("Gradle 缓存", KEEP)),
    );
    add(
        "GRADLE_USER_HOME",
        home.as_deref(),
        ".gradle",
        "wrapper/dists",
        Some(Kind("Gradle 发行包", KEEP)),
    );
    add(
        "NUGET_PACKAGES",
        home.as_deref(),
        ".nuget/packages",
        "",
        Some(Kind("NuGet 包", KEEP)),
    );
    add(
        "RUSTUP_HOME",
        home.as_deref(),
        ".rustup",
        "downloads",
        Some(Kind("Rustup 下载缓存", TOOL)),
    );
    add(
        "YARN_CACHE_FOLDER",
        local.as_deref(),
        "Yarn/Cache",
        "",
        Some(Kind("Node Yarn 缓存", TOOL)),
    );
    add(
        "PNPM_HOME",
        local.as_deref(),
        "pnpm",
        "store",
        Some(Kind("Node pnpm 共享存储", KEEP)),
    );
    add(
        "DOTNET_CLI_HOME",
        home.as_deref(),
        "",
        ".dotnet/tools/.store",
        Some(Kind(".NET 全局工具包", KEEP)),
    );
    if let Some(local) = local.filter(|p| scope.is_none_or(|root| key(p).starts_with(key(root)))) {
        roots.extend(
            drive::jetbrains::old_caches(&local.join("JetBrains"), rules)
                .into_iter()
                .map(|p| (p, Some(Kind("JetBrains 旧版本缓存", REVIEW)))),
        );
    }
    roots
}

fn profile(p: &Path) -> bool {
    plain_dir(p)
        && [".fingerprint", "deps", "build"]
            .iter()
            .all(|s| plain_dir(&p.join(s)))
}
fn rust_layout(p: &Path, children: &[PathBuf]) -> bool {
    if !(file(p, ".rustc_info.json") || file(p, "CACHEDIR.TAG")) {
        return false;
    }
    children.iter().any(|c| {
        profile(c)
            || (name(c).contains('-') && ["debug", "release"].iter().any(|s| profile(&c.join(s))))
    })
}
fn classify(
    p: &Path,
    files: &HashSet<String>,
    children: &[PathBuf],
    hint: Option<Kind>,
) -> Option<Kind> {
    let n = name(p);
    let has = |s: &str| files.contains(s);
    let sub = |s: &str| {
        children
            .iter()
            .any(|c| c.file_name().is_some_and(|a| a.eq_ignore_ascii_case(s)))
    };
    if has("pyvenv.cfg") {
        if same_env(p, "VIRTUAL_ENV") {
            return Some(Kind("Python 虚拟环境", "当前进程环境，保留"));
        }
        if sub("scripts") && file(&p.join("Scripts"), "python.exe")
            || sub("bin") && file(&p.join("bin"), "python")
        {
            return Some(PYTHON);
        }
        return Some(Kind("疑似 Python 环境", "解释器未核实，保留"));
    }
    if sub("conda-meta") && file(&p.join("conda-meta"), "history") {
        return Some(Kind(
            "Conda 环境",
            if same_env(p, "CONDA_PREFIX") {
                "当前进程环境，保留"
            } else {
                "保留环境"
            },
        ));
    }
    if sub("platforms") && sub("build-tools") {
        return Some(Kind("Android SDK", TOOL));
    }
    if has("cargo.toml") || has("pyproject.toml") || has("package.json") || has(".git") {
        return None;
    }
    if (has(".rustc_info.json") || has("cachedir.tag")) && rust_layout(p, children) {
        return Some(CARGO);
    }
    if hint.is_some() {
        return hint;
    }
    let parent = p.parent()?;
    match n.as_str() {
        "obj"
            if has("project.assets.json")
                && (has("project.nuget.cache")
                    || files.iter().any(|v| {
                        v.ends_with(".nuget.g.props") || v.ends_with(".nuget.g.targets")
                    })) =>
        {
            Some(Kind(".NET 中间构建文件", REVIEW))
        }
        "cmakefiles"
            if file(parent, "CMakeCache.txt")
                && (has("cmake.check_cache")
                    || has("targetdirectories.txt")
                    || has("cmakeconfigurelog.yaml")) =>
        {
            Some(Kind("CMake 构建缓存", REVIEW))
        }
        "node_modules" if file(parent, "package.json") => Some(Kind(
            "Node 项目依赖",
            if [
                "package-lock.json",
                "pnpm-lock.yaml",
                "yarn.lock",
                "bun.lock",
            ]
            .iter()
            .any(|f| file(parent, f))
            {
                "有锁文件，仍需核对"
            } else {
                "缺少锁文件，保留"
            },
        )),
        "_cacache" if sub("content-v2") || sub("index-v5") => Some(Kind("npm 缓存", TOOL)),
        "http-v2" | "http"
            if children.iter().any(|c| {
                let n = name(c);
                n.len() == 1 && n.as_bytes()[0].is_ascii_hexdigit()
            }) =>
        {
            Some(Kind("pip HTTP 缓存", TOOL))
        }
        "wheels" if plain_dir(&parent.join("http-v2")) => Some(Kind("pip wheel 缓存", TOOL)),
        "__pycache__" if files.iter().any(|s| s.ends_with(".pyc")) => {
            Some(Kind("Python 字节码", "先核实对应源码"))
        }
        ".pytest_cache" | ".mypy_cache" | ".ruff_cache" if has("cachedir.tag") => {
            Some(Kind("Python 工具缓存", REVIEW))
        }
        "build"
            if (file(parent, "build.gradle") || file(parent, "build.gradle.kts"))
                && (sub("intermediates") || sub("classes") || sub("outputs")) =>
        {
            Some(Kind("Gradle 构建产物", REVIEW))
        }
        ".next" if file(parent, "package.json") && (sub("cache") || has("build_id")) => {
            Some(Kind("Next.js 构建产物", "先核实部署用途"))
        }
        _ => None,
    }
}

fn discover(
    rules: &Rules,
    current: Option<&Path>,
    stop: &AtomicBool,
    stats: &mut Stats,
    mut emit: impl FnMut(Event) -> bool,
) -> Result<Vec<Candidate>> {
    let mut roots = if let Some(folder) = current {
        vec![(folder.to_owned(), None, false)]
    } else {
        let mut roots: Vec<_> = rules
            .roots
            .iter()
            .map(|p| (p.clone(), None, false))
            .collect();
        if rules.user_caches {
            roots.extend(
                known_roots(None, rules)
                    .into_iter()
                    .map(|(p, k)| (p, k, true)),
            );
        }
        roots
    };
    ensure!(
        !roots.is_empty(),
        "{}",
        tr("请先在 cleanup-rules.json 中添加常用目录")
    );
    roots.sort_by_key(|(p, _, _)| p.components().count());
    let mut rows: Vec<Candidate> = Vec::new();
    let mut large = Vec::new();
    let mut visited = HashSet::new();
    let mut examined = 0;
    'roots: for (root, hint, optional) in roots {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if !allowed(&root, rules) || root.ancestors().any(chat_storage) {
            if !optional {
                stats.skipped += 1;
            }
            if current.is_some() {
                anyhow::bail!(
                    "{}",
                    tr("请选择本地固定磁盘中的普通子目录，避开保护目录和链接")
                );
            }
            continue;
        }
        if rows
            .iter()
            .any(|x| key(&root).starts_with(key(&x.path)) || key(&x.path).starts_with(key(&root)))
        {
            continue;
        }
        let mut todo = VecDeque::from([(root, 0u8, hint)]);
        while let Some((p, depth, hint)) = todo.pop_front() {
            if stop.load(Ordering::Relaxed) {
                break 'roots;
            }
            if stats.scanned >= MAX_DIRS || rows.len() >= MAX_ROWS {
                stats.limited = true;
                break 'roots;
            }
            if !visited.insert(key(&p)) && hint.is_none() {
                continue;
            }
            if !plain_dir(&p) || held(&p) {
                stats.skipped += 1;
                continue;
            }
            stats.scanned += 1;
            if stats.scanned == 1 || stats.scanned % 128 == 0 {
                if !emit(Event::Progress(stats.scanned)) || stop.load(Ordering::Relaxed) {
                    break 'roots;
                }
            }
            let Ok(dir) = fs::read_dir(&p) else {
                stats.skipped += 1;
                continue;
            };
            let mut files = HashSet::new();
            let mut children = Vec::new();
            let mut project = false;
            let mut direct = Vec::new();
            for entry in dir {
                if stop.load(Ordering::Relaxed) {
                    break 'roots;
                }
                examined += 1;
                if examined > 500_000 {
                    stats.limited = true;
                    break 'roots;
                }
                let Ok(e) = entry else {
                    stats.skipped += 1;
                    continue;
                };
                let Ok(meta) = e.metadata() else {
                    stats.skipped += 1;
                    continue;
                };
                let path = e.path();
                if e.file_name().eq_ignore_ascii_case(".git") {
                    project = true;
                    continue;
                }
                if !regular(&meta) {
                    stats.skipped += 1;
                    continue;
                }
                if meta.is_dir() {
                    if rules.blocked(&path)
                        || chat_storage(&path)
                        || drive::blocked(&path, rules)
                        || matches!(
                            name(&path).as_str(),
                            "vendor" | "backup" | "node_modules_backup"
                        )
                    {
                        continue;
                    }
                    if children.len() >= MAX_DIRS {
                        stats.limited = true;
                        break;
                    }
                    children.push(path);
                } else if meta.is_file() {
                    files.insert(name(&path));
                    if current.is_some() && direct.len() < MAX_ROWS && !rules.blocked(&path) {
                        if let Some(row) = files::large_item(path, &meta) {
                            direct.push(row);
                        }
                    }
                }
            }
            if project {
                files.insert(".git".to_owned());
            }
            let kind = classify(&p, &files, &children, hint);
            let custom = || {
                rules.custom.iter().find(|c| {
                    name(&p) == c.directory.to_lowercase()
                        && files.contains(&c.marker.to_lowercase())
                        && ![".git", "cargo.toml", "package.json", "pyproject.toml"]
                            .iter()
                            .any(|k| files.contains(*k))
                })
            };
            let picked = match kind {
                Some(Kind(label, advice)) => Some((tr(label).to_owned(), advice, None)),
                None => custom().map(|c| {
                    (
                        c.label.clone(),
                        "自定义匹配，仅查看",
                        Some(c.marker.to_lowercase()),
                    )
                }),
            };
            if let Some((kind, advice, marker)) = picked {
                rows.push(Candidate {
                    path: p,
                    kind,
                    advice,
                    marker,
                });
                continue;
            }
            if !project
                && ![
                    "cargo.toml",
                    "package.json",
                    "pyproject.toml",
                    ".rustc_info.json",
                ]
                .iter()
                .any(|n| files.contains(*n))
            {
                for row in direct {
                    if large.len() >= MAX_ROWS {
                        stats.limited = true;
                        break;
                    }
                    large.push(row);
                }
            }
            if depth < rules.depth
                && hint.is_none()
                && !matches!(
                    name(&p).as_str(),
                    "node_modules"
                        | ".venv"
                        | "venv"
                        | "site-packages"
                        | ".rustup"
                        | ".gradle"
                        | ".cargo"
                        | "androidsdk"
                        | "__pycache__"
                )
            {
                for child in children {
                    if todo.len() >= MAX_DIRS {
                        stats.limited = true;
                        break;
                    }
                    todo.push_back((child, depth + 1, None));
                }
            }
        }
    }
    for row in large {
        if !emit(Event::Hit(row)) {
            break;
        }
    }
    Ok(rows)
}

fn measure(c: &Candidate, rules: &Rules, stop: &AtomicBool, budget: &mut usize) -> Option<Item> {
    let mut stack = vec![(c.path.clone(), 0)];
    let mut bytes = 0u64;
    let mut count = 0;
    let mut sample = None;
    let mut max_size = 0u64;
    let mut latest = SystemTime::UNIX_EPOCH;
    while let Some((dir, depth)) = stack.pop() {
        if stop.load(Ordering::Relaxed) || depth > 128 || !plain_dir(&dir) || held(&dir) {
            return None;
        }
        let before = fs::symlink_metadata(&dir).ok()?.modified().ok()?;
        for entry in fs::read_dir(&dir).ok()? {
            if stop.load(Ordering::Relaxed) || *budget == 0 {
                return None;
            }
            *budget -= 1;
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            if !regular(&meta) {
                return None;
            }
            let child = entry.path();
            if meta.is_dir() {
                if rules.blocked(&child) || chat_storage(&child) {
                    return None;
                }
                stack.push((child, depth + 1));
            } else if meta.is_file() && meta.len() > 0 {
                if !rules.exclude.is_empty() && rules.blocked(&child) {
                    return None;
                }
                let n = name(&child);
                let marker = matches!(
                    n.as_str(),
                    "cachedir.tag"
                        | ".rustc_info.json"
                        | ".cargo-lock"
                        | "pyvenv.cfg"
                        | ".gitignore"
                        | ".keep"
                        | ".gitkeep"
                ) || (dir == c.path && c.marker.as_ref() == Some(&n));
                if marker {
                    continue;
                }
                count += 1;
                bytes = bytes.checked_add(meta.len())?;
                latest = latest.max(meta.modified().ok()?);
                if meta.len() > max_size {
                    max_size = meta.len();
                    sample = Some(child);
                }
            }
        }
        if fs::symlink_metadata(&dir).ok()?.modified().ok()? != before {
            return None;
        }
    }
    let days = latest.elapsed().unwrap_or_default().as_secs() / 86400;
    let advice = if days < u64::from(rules.recent_days)
        && matches!(c.advice, "按项目和用途核对" | REVIEW)
    {
        "近期有写入，保留"
    } else {
        c.advice
    };
    Some(Item {
        review: None,
        path: c.path.clone(),
        kind: c.kind.clone(),
        advice,
        bytes,
        days,
        count,
        sample: sample?,
    })
}
pub(super) fn extended_apps(profile: &Path) -> bool {
    let path = profile.with_file_name("cleanup-extended-apps.json");
    fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && regular(&m) && m.len() == 4)
        && fs::read(path).is_ok_and(|v| v == b"true")
}
pub(super) fn scan(
    profile: &Path,
    current: Option<&Path>,
    mode: Mode,
    stop: &AtomicBool,
    mut emit: impl FnMut(Event) -> bool,
) -> Result<()> {
    let mut rules = Rules::read(profile)?;
    rules.extended_apps = extended_apps(profile);
    match mode {
        Mode::Drive => drive::run(current.context("drive")?, &rules, stop, &mut emit),
        Mode::Example => drive::example(current.context("demo")?, &rules, stop, &mut emit),
        Mode::Smart => smart(current.context("folder")?, &rules, stop, &mut emit),
        Mode::Development => run(&rules, None, stop, &mut emit),
        Mode::Current => run(&rules, Some(current.context("folder")?), stop, &mut emit),
        Mode::Applications => files::applications(&rules, stop, &mut emit),
        Mode::Zip | Mode::Versions => {
            review::run(current.context("folder")?, mode, &rules, stop, &mut emit)
        }
        Mode::Duplicates => files::duplicates(current.context("folder")?, &rules, stop, &mut emit),
    }
}
fn run(
    rules: &Rules,
    current: Option<&Path>,
    stop: &AtomicBool,
    mut emit: impl FnMut(Event) -> bool,
) -> Result<()> {
    let mut stats = Stats::default();
    let rows = discover(rules, current, stop, &mut stats, &mut emit)?;
    let mut budget = MAX_ENTRIES;
    for candidate in rows {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if budget == 0 {
            stats.limited = true;
            break;
        }
        let row = allowed(&candidate.path, rules)
            .then(|| measure(&candidate, rules, stop, &mut budget))
            .flatten();
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Some(row) = row {
            if !emit(Event::Hit(row)) {
                return Ok(());
            }
        } else {
            stats.skipped += 1;
            if budget == 0 {
                stats.limited = true;
            }
        }
    }
    if !stop.load(Ordering::Relaxed) {
        emit(Event::Done(stats));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = env::temp_dir().join(format!(
                "zsdesk-space-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
        fn put(&self, name: &str, data: &[u8]) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
        fn rust(&self, dir: &str, profile: &str) {
            self.put(&format!("{dir}/.rustc_info.json"), b"{}");
            for part in [".fingerprint", "build", "deps"] {
                self.put(&format!("{dir}/{profile}/{part}/a"), b"123");
            }
        }
        fn read(&self, rules: &Rules) -> Vec<Item> {
            let mut items = vec![];
            run(rules, Some(&self.0), &AtomicBool::new(false), |event| {
                if let Event::Hit(row) = event {
                    items.push(row);
                }
                true
            })
            .unwrap();
            items
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if self.0.parent() == Some(env::temp_dir().as_path())
                && plain_dir(&self.0)
                && name(&self.0).starts_with(&format!("zsdesk-space-{}-", std::process::id()))
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    #[test]
    fn detects_external_and_cross_target_without_guessing_from_names() {
        let f = Fixture::new();
        f.rust("中文 外置缓存", "release");
        f.rust("custom", "aarch64-pc-windows-msvc/debug");
        f.put("target/.rustc_info.json", b"");
        f.put("target/release/output.exe", b"demo");
        f.put("unrelated/target/deps/lib", b"source");
        f.rust("project", "debug");
        f.put("project/Cargo.toml", b"[workspace]");
        f.put("inside/.git/objects/a", b"private");
        f.rust("inside/target", "debug");
        let rows = f.read(&Rules::default());
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.kind == tr(CARGO.0)
            && r.bytes == 9
            && r.days == 0
            && r.advice == "近期有写入，保留"));
        assert_eq!(
            fs::read(f.0.join("target/release/output.exe")).unwrap(),
            b"demo"
        );
    }
    #[test]
    fn environments_are_atomic_even_with_nested_caches() {
        let f = Fixture::new();
        f.put("toolchain/pyvenv.cfg", b"x");
        f.put("toolchain/Scripts/python.exe", b"stub");
        f.put("toolchain/Lib/__pycache__/x.pyc", b"a");
        f.put("incomplete/pyvenv.cfg", b"");
        f.put("incomplete/Lib/site-packages/pkg.py", b"source");
        f.put("data/conda-meta/history", b"log");
        f.put(".venv/only-name", b"");
        let rows = f.read(&Rules::default());
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|r| r.kind == tr(PYTHON.0) && r.bytes == 5));
        assert!(rows.iter().all(|r| r.advice.contains("保留")));
    }
    #[test]
    fn build_cache_names_alone_do_not_identify_dotnet_or_cmake() {
        let f = Fixture::new();
        for path in [
            "a/obj/project.assets.json",
            "a/obj/project.nuget.cache",
            "b/CMakeCache.txt",
            "b/CMakeFiles/cmake.check_cache",
            "c/obj/file",
            "d/CMakeFiles/CMakeOutput.log",
        ] {
            f.put(path, b"1");
        }
        let rows = f.read(&Rules::default());
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().any(|r| r.kind == tr(".NET 中间构建文件")));
        assert!(rows.iter().any(|r| r.kind == tr("CMake 构建缓存")));
    }
    #[test]
    fn tools_need_corresponding_markers() {
        let f = Fixture::new();
        for path in [
            "py/http-v2/c/payload",
            "npm/_cacache/content-v2/data",
            "web/package.json",
            "web/node_modules/x/index.js",
            "web/package-lock.json",
            "jvm/build.gradle.kts",
            "jvm/build/outputs/output.apk",
            "py/.pytest_cache/CACHEDIR.TAG",
            "py/__pycache__/x.pyc",
            "unknown/build/outputs/a",
            "unknown/node_modules/a",
            "unknown/http-v2/test/abc",
        ] {
            f.put(path, b"x");
        }
        f.put("py/.pytest_cache/v/cache/nodeids", b"[]");
        let rows = f.read(&Rules::default());
        assert_eq!(rows.len(), 6, "{rows:?}");
        assert!(rows
            .iter()
            .all(|x| !x.path.starts_with(f.0.join("unknown"))));
    }
    #[test]
    fn config_is_bounded_and_cannot_run_commands() {
        for bad in [
            r#"{"version":2}"#,
            r#"{"roots":["C:\\"]}"#,
            r#"{"roots":["\\\\host\\share\\cache"]}"#,
            r#"{"exclude":[".."]}"#,
            r#"{"depth":8}"#,
            r#"{"command":"do something"}"#,
            r#"{"custom":[{"label":"a","directory":"*","marker":"file"}]}"#,
            r#"{"custom":[{"label":"a","directory":"x","marker":"../file"}]}"#,
        ] {
            assert!(Rules::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
    #[test]
    fn exclude_keep_marker_and_overlapping_roots_take_precedence() {
        let f = Fixture::new();
        f.rust("skip", "release");
        f.rust("keep", "release");
        f.put("keep/.zsdesk-keep", b"");
        f.put("sub/.bench/bench.tag", b"x");
        f.put("sub/.bench/source", b"data");
        f.put("other/.bench/a", b"");
        f.rust("releases/v1", "debug");
        let json = serde_json::json!({"version":1,"roots":[f.0,f.0.join("sub"),f.0],"exclude":[f.0.join("SKIP")],"user_caches":false,
          "custom":[{"label":"Benchmark","directory":".bench","marker":"bench.tag"}]});
        let rules = Rules::parse(&serde_json::to_vec(&json).unwrap()).unwrap();
        let mut seen = vec![];
        run(&rules, None, &AtomicBool::new(false), |e| {
            if let Event::Hit(x) = e {
                seen.push(x)
            }
            true
        })
        .unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].kind, "Benchmark");
        assert_eq!(seen[0].bytes, 4);
    }
    #[test]
    fn cancelled_incomplete_and_protected_sizes_never_report_zero() {
        let f = Fixture::new();
        f.rust("cache", "release");
        f.put("cache/inner/.zsdesk-keep", b"");
        let rows = f.read(&Rules::default());
        assert!(rows.is_empty());
        let stop = AtomicBool::new(false);
        let mut count = 0;
        run(&Rules::default(), Some(&f.0), &stop, |_| {
            count += 1;
            stop.store(true, Ordering::Release);
            true
        })
        .unwrap();
        assert_eq!(count, 1);
        let c = Candidate {
            path: f.0.clone(),
            kind: String::new(),
            advice: REVIEW,
            marker: None,
        };
        assert!(measure(&c, &Rules::default(), &AtomicBool::new(false), &mut 0).is_none());
    }
    #[test]
    fn directory_links_are_not_traversed_if_available() {
        let f = Fixture::new();
        let outside = Fixture::new();
        outside.rust("external", "release");
        let link = f.0.join("alias");
        if std::os::windows::fs::symlink_dir(&outside.0, &link).is_err() {
            return;
        }
        assert!(!allowed(&link.join("external"), &Rules::default()));
        assert!(f.read(&Rules::default()).is_empty());
        fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn no_placeholder_for_empty_marker_only_or_excluded_items() {
        let f = Fixture::new();
        f.put("tools/pyvenv.cfg", b"home=none");
        f.put("tools/Scripts/python.exe", b"");
        f.put("py/.pytest_cache/CACHEDIR.TAG", b"marker");
        f.put("custom/.bench-cache/CACHEDIR.TAG", b"marker");
        f.put("py/__pycache__/test.pyc", b"");
        f.put("npm/_cacache/content-v2/empty", b"");
        let r = Rules::parse(
            br#"{"custom":[{"label":"test","directory":".bench-cache","marker":"CACHEDIR.TAG"}]}"#,
        )
        .unwrap();
        assert!(f.read(&r).is_empty());
        f.put("py/__pycache__/real.pyc", b"abc");
        let rows = f.read(&r);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].count, rows[0].bytes), (1, 3));
        assert!(rows[0].sample.ends_with("real.pyc"));
    }
    #[test]
    fn explicit_duplicate_scan_verifies_content_and_skips_projects_and_hardlinks() {
        let f = Fixture::new();
        for (name, first) in [
            ("one.bin", 1u8),
            ("two.bin", 1),
            ("different.bin", 2),
            ("linked.bin", 1),
            ("project/ignored.bin", 1),
        ] {
            f.put(name, &[first]);
            fs::OpenOptions::new()
                .write(true)
                .open(f.0.join(name))
                .unwrap()
                .set_len(32 * 1024 * 1024)
                .unwrap();
        }
        f.put("project/Cargo.toml", b"");
        fs::hard_link(f.0.join("linked.bin"), f.0.join("other-link.bin")).unwrap();
        let mut hits = vec![];
        files::duplicates(
            &f.0,
            &Rules::default(),
            &AtomicBool::new(false),
            &mut |event| {
                if let Event::Hit(x) = event {
                    hits.push(name(&x.path));
                }
                true
            },
        )
        .unwrap();
        hits.sort();
        assert_eq!(hits, vec!["one.bin", "two.bin"]);
    }
    #[test]
    fn old_installer_rule_requires_both_size_age_and_filename() {
        let f = Fixture::new();
        f.put("app-setup.exe", b"test");
        let path = f.0.join("app-setup.exe");
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(4 * 1024 * 1024).unwrap();
        assert!(files::large_item(path.clone(), &file.metadata().unwrap()).is_none());
        file.set_modified(SystemTime::now() - std::time::Duration::from_secs(12 * 86400))
            .unwrap();
        assert!(files::large_item(path.clone(), &file.metadata().unwrap()).is_some());
        assert!(files::large_item(f.0.join("app.exe"), &file.metadata().unwrap()).is_none());
        file.set_len(1).unwrap();
        assert!(files::large_item(path, &file.metadata().unwrap()).is_none());
    }
}

// Folder selection triggers a single job. A specialized result takes priority
// over a generic duplicate, and a protected comparison file must survive.
fn smart(
    root: &Path,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    if drive::chat::selected_folder(root, rules, stop, emit) {
        return Ok(());
    }
    smart_roots(root, rules, None, stop, emit)
}
fn smart_roots(
    root: &Path,
    rules: &Rules,
    roots: Option<&[PathBuf]>,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    let mut rows = Vec::new();
    let mut paths = HashSet::new();
    let mut survivors = HashSet::new();
    let mut stats = Stats::default();
    for mode in [Mode::Zip, Mode::Versions, Mode::Duplicates] {
        if stop.load(Ordering::Acquire) || !emit(Event::Stage(mode)) {
            return Ok(());
        }
        let mut disconnected = false;
        let mut collect = |event: Event| {
            if stop.load(Ordering::Relaxed) || disconnected {
                return false;
            }
            match event {
                Event::Hit(row) => {
                    if let Some(other) = row.review.as_ref().and_then(|r| r.other.as_ref()) {
                        survivors.insert(key(other));
                    }
                    if rows.len() >= MAX_ROWS {
                        stats.limited = true;
                        return false;
                    }
                    if paths.insert(key(&row.path)) {
                        rows.push(row);
                    }
                }
                Event::Progress(n) => disconnected = !emit(Event::Progress(n)),
                Event::Done(s) => {
                    stats.scanned += s.scanned;
                    stats.skipped += s.skipped;
                    stats.limited |= s.limited;
                }
                _ => {}
            }
            !disconnected
        };
        if mode == Mode::Duplicates {
            files::duplicates_at(root, rules, roots, stop, &mut collect)?;
        } else {
            review::run_at(root, mode, rules, roots, stop, &mut collect)?;
        }
        if disconnected {
            return Ok(());
        }
    }
    for mut row in rows {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if survivors.contains(&key(&row.path)) {
            if let Some(r) = &mut row.review {
                if r.action.take().is_some() {
                    row.advice = "用作对照，保留";
                }
            }
        }
        if !emit(Event::Hit(row)) {
            return Ok(());
        }
    }
    if !stop.load(Ordering::Acquire) {
        emit(Event::Done(stats));
    }
    Ok(())
}
#[cfg(test)]
mod smart_tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn folder_scan_runs_three_checks_once_and_keeps_ambiguous_archives() {
        let p = env::temp_dir().join(format!("zsdesk-smart-{}", std::process::id()));
        fs::create_dir(&p).unwrap();
        let mut z = zip::ZipWriter::new(fs::File::create(p.join("记录.zip")).unwrap());
        z.start_file("实际.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(b"demo").unwrap();
        drop(z.finish().unwrap());
        fs::write(p.join("实际.txt"), b"demo").unwrap();
        for i in 1..=4 {
            fs::write(p.join(format!("稿件-v{i}.txt")), b"same").unwrap();
            fs::write(p.join(format!("存档-v{i}.zip")), b"not a complete zip").unwrap();
        }
        let mut phases = vec![];
        let mut rows = vec![];
        let mut done = 0;
        smart(
            &p,
            &Rules::default(),
            &AtomicBool::new(false),
            &mut |event| {
                match event {
                    Event::Stage(m) => phases.push(m),
                    Event::Hit(r) => rows.push(r),
                    Event::Done(_) => done += 1,
                    _ => {}
                }
                true
            },
        )
        .unwrap();
        assert_eq!(phases, [Mode::Zip, Mode::Versions, Mode::Duplicates]);
        assert_eq!(done, 1);
        assert_eq!(rows.len(), 9);
        let candidates: Vec<_> = rows
            .iter()
            .filter(|x| x.review.as_ref().is_some_and(|r| r.action.is_some()))
            .collect();
        assert_eq!(candidates.len(), 2);
        assert!(candidates.iter().any(|x| x.path.ends_with("记录.zip")));
        assert!(candidates.iter().any(|x| x.path.ends_with("稿件-v1.txt")));
        let stop = AtomicBool::new(false);
        let mut calls = 0;
        smart(&p, &Rules::default(), &stop, &mut |e| {
            calls += 1;
            assert!(matches!(e, Event::Stage(Mode::Zip)));
            stop.store(true, Ordering::Release);
            true
        })
        .unwrap();
        assert_eq!(calls, 1);
        for e in fs::read_dir(&p).unwrap() {
            let e = e.unwrap();
            assert!(e.file_type().unwrap().is_file());
            fs::remove_file(e.path()).unwrap();
        }
        fs::remove_dir(&p).unwrap();
    }
}

pub(super) fn skipped_detail(detail: String) -> Review {
    Review {
        detail,
        ..Default::default()
    }
}
