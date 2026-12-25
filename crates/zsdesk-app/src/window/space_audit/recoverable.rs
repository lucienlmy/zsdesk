//! Explicit, whole-unit recovery only. Never purge a tool cache or run a tool.
//! A stable metadata snapshot is required both at scan and at confirmation.
use super::*;
use std::{
    collections::BTreeMap,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KindOfUnit {
    Rust,
    JetBrains,
    Npm,
    Pip,
}
impl KindOfUnit {
    fn title(self) -> &'static str {
        match self {
            Self::Rust => "旧 Rust 构建缓存",
            Self::JetBrains => "JetBrains 旧版本缓存",
            Self::Npm => "npm 包内容缓存",
            Self::Pip => "pip 下载缓存",
        }
    }
    fn days(self) -> u64 {
        if matches!(self, Self::Rust | Self::JetBrains) {
            30
        } else {
            1
        }
    }
    fn owners(self) -> &'static [&'static str] {
        match self {
            Self::JetBrains => jetbrains::OWNERS,
            Self::Rust => &[
                "rustc.",
                "cargo.",
                "rust-analyzer",
                "rustdoc.",
                "cl.",
                "link.",
                "lld-link.",
            ],
            Self::Npm => &["npm.", "npx.", "pnpm.", "yarn."],
            Self::Pip => &["pip.", "pip3", "uv.", "python-install"],
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unit {
    pub kind: KindOfUnit,
    pub path: PathBuf,
    volume: Disk,
    signature: [u8; 32],
    pub bytes: u64,
    pub files: u64,
    pub days: u64,
    pub(in super::super) stamp: Stamp,
}
fn unavailable(kind: KindOfUnit, ps: Option<&HashSet<String>>) -> bool {
    ps.is_none_or(|set| {
        set.iter()
            .any(|n| kind.owners().iter().any(|p| n.starts_with(p)))
    })
}
fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn hashed_build(s: &str) -> bool {
    s.rsplit_once('-')
        .is_some_and(|(a, b)| !a.is_empty() && hex(b, 16))
}
fn shape(kind: KindOfUnit, rel: &Path, folder: bool) -> bool {
    let bits: Vec<_> = rel
        .iter()
        .map(|x| x.to_string_lossy().to_ascii_lowercase())
        .collect();
    let b: Vec<_> = bits.iter().map(String::as_str).collect();
    match kind {
        KindOfUnit::JetBrains => jetbrains::cache_entry(rel, folder),
        KindOfUnit::Npm => match b.as_slice() {
            ["tmp"] => folder,
            ["content-v2"] | ["content-v2", "sha512"] | ["index-v5"] => folder,
            ["content-v2", "sha512", a] | ["index-v5", a] => folder && hex(a, 2),
            ["content-v2", "sha512", a, z] | ["index-v5", a, z] => folder && hex(a, 2) && hex(z, 2),
            ["content-v2", "sha512", a, z, h] => !folder && hex(a, 2) && hex(z, 2) && hex(h, 124),
            ["index-v5", a, z, h] => !folder && hex(a, 2) && hex(z, 2) && hex(h, 60),
            _ => false,
        },
        KindOfUnit::Pip => {
            if folder {
                b.len() <= 5 && b.iter().all(|x| hex(x, 1))
            } else {
                b.len() == 6
                    && b[..5].iter().all(|x| hex(x, 1))
                    && hex(b[5].strip_suffix(".body").unwrap_or(b[5]), 56)
                    && b[5].starts_with(&b[..5].join(""))
            }
        }
        KindOfUnit::Rust => {
            if b.len() == 1 {
                return if folder {
                    matches!(
                        b[0],
                        "deps" | "build" | ".fingerprint" | "incremental" | "examples"
                    )
                } else {
                    matches!(
                        b[0],
                        ".cargo-lock" | ".cargo-build-lock" | ".cargo-artifact-lock"
                    )
                };
            }
            let leaf = *b.last().unwrap();
            if matches!(
                leaf,
                ".git"
                    | ".hg"
                    | ".svn"
                    | "vendor"
                    | "backup"
                    | "backups"
                    | "node_modules"
                    | "cargo.toml"
                    | "pyvenv.cfg"
                    | ".zsdesk-keep"
                    | "package.json"
                    | "src"
                    | "workspace"
            ) {
                return false;
            }
            let ext = leaf.rsplit_once('.').map_or("", |x| x.1);
            if !folder
                && matches!(
                    ext,
                    "docx"
                        | "doc"
                        | "xls"
                        | "xlsx"
                        | "pdf"
                        | "pptx"
                        | "dwg"
                        | "zip"
                        | "rar"
                        | "7z"
                        | "bak"
                        | "db"
                        | "sqlite"
                        | "psd"
                        | "blend"
                        | "mp4"
                        | "mov"
                        | "wav"
                        | "mp3"
                        | "msi"
                        | "apk"
                        | "aab"
                        | "pem"
                        | "key"
                        | "pfx"
                        | "py"
                        | "ps1"
                        | "toml"
                )
            {
                return false;
            }
            match b[0] {
                "deps" => {
                    !folder
                        && b.len() == 2
                        && matches!(
                            ext,
                            "d" | "rmeta"
                                | "rlib"
                                | "lib"
                                | "exp"
                                | "dll"
                                | "pdb"
                                | "obj"
                                | "o"
                                | "a"
                                | "so"
                                | "exe"
                                | "dylib"
                                | "rgu"
                                | "bc"
                                | "rmeta.tmp"
                        )
                        && leaf.split(['.', '-']).any(|p| hex(p, 16))
                }
                ".fingerprint" => {
                    hashed_build(b[1])
                        && (folder && b.len() == 2
                            || !folder && b.len() == 3 && matches!(ext, "" | "json" | "timestamp"))
                }
                "build" => {
                    hashed_build(b[1])
                        && (b.len() == 2 && folder
                            || b.len() == 3
                                && (if folder {
                                    b[2] == "out"
                                } else {
                                    matches!(
                                        leaf,
                                        "invoked.timestamp"
                                            | "output"
                                            | "stderr"
                                            | "root-output"
                                            | "out"
                                    ) || leaf.starts_with("build-script-")
                                        || leaf.starts_with("build_script_")
                                })
                            || b.len() > 3
                                && b[2] == "out"
                                && (folder
                                    || matches!(
                                        ext,
                                        "a" | "lib" | "o" | "obj" | "pdb" | "exp" | "rmeta" | "bc"
                                    )
                                    || leaf == "private.rs"))
                }
                "incremental" => {
                    b[1].contains('-')
                        && (folder
                            || matches!(
                                ext,
                                "o" | "obj" | "bin" | "lock" | "bc" | "rmeta" | "part"
                            ))
                }
                _ => false,
            }
        }
    }
}
fn defined(kind: KindOfUnit, dir: &Path, disk: &Disk) -> bool {
    let root = &disk.root;
    let local = dirs::data_local_dir();
    let here = key(dir);
    let base = root.join("codex操作目录/cache");
    match kind {
        KindOfUnit::JetBrains => local.is_some_and(|base| {
            dir.parent()
                .and_then(Path::parent)
                .is_some_and(|p| key(p) == key(&base.join("JetBrains")))
                && matches!(name(dir).as_str(), "caches" | "index")
        }),
        KindOfUnit::Rust => {
            let Some(parent) = dir.parent() else {
                return false;
            };
            if !matches!(name(dir).as_str(), "debug" | "release")
                || !file(dir, ".cargo-lock")
                || !["deps", "build", ".fingerprint"]
                    .iter()
                    .all(|n| plain_dir(&dir.join(n)))
            {
                return false;
            }
            let marked = file(parent, ".rustc_info.json") && file(parent, "CACHEDIR.TAG");
            marked
                && inside(&base, dir)
                && !file(parent, "Cargo.toml")
                && !parent.join("vendor").exists()
                && !parent.join("package").exists()
        }
        KindOfUnit::Npm => {
            let Some(parent) = dir.parent() else {
                return false;
            };
            let names = [
                base.join("npm/_cacache"),
                base.join("npm-downloads/_cacache"),
            ];
            name(dir) == "content-v2"
                && (names.iter().any(|p| key(parent) == key(p))
                    || local.is_some_and(|p| key(parent) == key(&p.join("npm-cache/_cacache"))))
                && plain_dir(&dir.join("sha512"))
                && plain_dir(&parent.join("index-v5"))
                && !protected_marker(parent)
        }
        KindOfUnit::Pip => {
            [
                "pip/http",
                "pip/http-v2",
                "python-downloads/http",
                "python-downloads/http-v2",
            ]
            .iter()
            .any(|p| here == key(&base.join(p)))
                || local.is_some_and(|x| {
                    ["pip/cache/http", "pip/cache/http-v2"]
                        .iter()
                        .any(|p| here == key(&x.join(p)))
                })
        }
    }
}
fn meta(p: &Path, dir: bool) -> Result<(fs::File, Stamp, u32, u32)> {
    let h = fs::OpenOptions::new()
        .read(true)
        .share_mode(5)
        .custom_flags(0x00200000 | if dir { 0x02000000 } else { 0 })
        .open(p)?;
    let m = h.metadata()?;
    ensure!(
        regular(&m) && m.is_dir() == dir && m.file_attributes() & 0x4007 == 0,
        "受保护或非普通项目"
    );
    let mut stat = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(HANDLE(h.as_raw_handle()), &mut stat)?;
    }
    let stamp = Stamp {
        volume: stat.dwVolumeSerialNumber,
        id: ((stat.nFileIndexHigh as u64) << 32) | stat.nFileIndexLow as u64,
        len: m.len(),
        time: m.modified()?,
    };
    ensure!(stamp.id != 0, "无法核实文件标识");
    Ok((h, stamp, stat.nNumberOfLinks, m.file_attributes()))
}
fn inspect(
    dir: &Path,
    kind: KindOfUnit,
    disk: &Disk,
    rules: &Rules,
    stop: &AtomicBool,
    live: Option<&HashSet<String>>,
) -> Result<Unit> {
    ensure!(
        !held(&disk.root) && eligible_root(&disk.root, dir, rules) && defined(kind, dir, disk),
        "不是可独立回收的缓存位置"
    );
    ensure!(!unavailable(kind, live), "工具正在运行或无法确认");
    if kind == KindOfUnit::JetBrains {
        ensure!(
            rules.user_caches && jetbrains::still_old(dir, rules),
            "没有核实同一产品的更新版本"
        );
    }
    if kind == KindOfUnit::Rust
        && dir
            .join("examples")
            .read_dir()
            .is_ok_and(|mut list| list.next().is_some())
    {
        anyhow::bail!("含示例程序，保留整个配置");
    }
    if kind == KindOfUnit::Npm {
        // Node also hosts editors and other desktop tools. Require a quiet
        // package cache, not the absence of every node.exe on the computer.
        let base = dir.parent().context("缺少 npm 缓存根目录")?;
        for folder in ["tmp", "index-v5"] {
            let p = base.join(folder);
            match fs::symlink_metadata(&p) {
                Ok(m) => ensure!(
                    regular(&m)
                        && m.is_dir()
                        && !held(&p)
                        && m.modified()?.elapsed()?.as_secs() >= 86400,
                    "下载缓存近期有活动"
                ),
                Err(e) if e.kind() == io::ErrorKind::NotFound && folder == "tmp" => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    let (hold, stamp, _, _) = meta(dir, true)?;
    ensure!(stamp.volume == disk.serial, "磁盘已更换");
    let mut digest = blake3::Hasher::new();
    let mut dirs = vec![dir.to_owned()];
    let mut bytes = 0u64;
    let mut count = 0u64;
    let mut visits = 0;
    let mut latest = stamp.time;
    let mut identities = BTreeMap::<u64, (u32, u32)>::new();
    while let Some(folder) = dirs.pop() {
        ensure!(
            !stop.load(Ordering::Acquire) && plain_dir(&folder) && !held(&folder),
            "已停止或目录受保护"
        );
        let before = fs::symlink_metadata(&folder)?.modified()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&folder)? {
            visits += 1;
            ensure!(
                visits <= 65000 && !stop.load(Ordering::Acquire),
                "超出核对范围"
            );
            names.push(entry?.file_name());
        }
        names.sort();
        for n in names {
            ensure!(!stop.load(Ordering::Acquire), "已停止");
            let p = folder.join(&n);
            let rel = p.strip_prefix(dir)?;
            let md = fs::symlink_metadata(&p)?;
            ensure!(
                regular(&md)
                    && rel.components().count() <= 30
                    && !rules.blocked(&p)
                    && !chat_storage(&p)
                    && !files::recovery_file(&p)
                    && !guarded(&p, rules)
                    && (if kind == KindOfUnit::Npm {
                        shape(kind, &Path::new("content-v2").join(rel), md.is_dir())
                    } else {
                        shape(kind, rel, md.is_dir())
                    }),
                "含有其他文件或保护项"
            );
            let (_h, id, links, attr) = meta(&p, md.is_dir())?;
            ensure!(id.volume == disk.serial, "卷标识变化");
            latest = latest.max(id.time);
            ensure!(
                latest
                    .elapsed()
                    .is_ok_and(|e| e.as_secs() >= kind.days() * 86400),
                "近期有写入"
            );
            let pathbytes: Vec<u8> = rel
                .as_os_str()
                .encode_wide()
                .flat_map(u16::to_le_bytes)
                .collect();
            digest.update(&(pathbytes.len() as u64).to_le_bytes());
            digest.update(&pathbytes);
            digest.update(&attr.to_le_bytes());
            digest.update(&id.id.to_le_bytes());
            digest.update(&id.len.to_le_bytes());
            digest.update(&links.to_le_bytes());
            digest.update(
                &id.time
                    .duration_since(SystemTime::UNIX_EPOCH)?
                    .as_nanos()
                    .to_le_bytes(),
            );
            if md.is_dir() {
                dirs.push(p);
                continue;
            }
            let e = identities.entry(id.id).or_insert((0, links));
            e.0 += 1;
            ensure!(e.1 == links, "硬链接已变化");
            if id.len != 0 && name(&p) != ".cargo-lock" {
                count += 1;
                bytes = bytes.checked_add(id.len).context("文件大小溢出")?;
            }
        }
        ensure!(
            fs::symlink_metadata(&folder)?.modified()? == before,
            "扫描期间目录已变化"
        );
    }
    ensure!(
        identities.values().all(|(n, total)| n == total),
        "含跨目录硬链接"
    );
    ensure!(
        bytes > 0 && count > 0 && latest.elapsed()?.as_secs() >= kind.days() * 86400,
        "缓存为空或近期写入"
    );
    ensure!(hold.metadata()?.modified()? == stamp.time, "目录发生变化");
    Ok(Unit {
        kind,
        path: dir.to_owned(),
        volume: disk.clone(),
        signature: *digest.finalize().as_bytes(),
        bytes,
        files: count,
        stamp,
        days: latest.elapsed()?.as_secs() / 86400,
    })
}
pub(super) fn collect(
    row: &mut Item,
    scope: &Path,
    disk: &Disk,
    rules: &Rules,
    stop: &AtomicBool,
    live: Option<&HashSet<String>>,
) -> Vec<Item> {
    let mut out = Vec::new();
    let mut paths = Vec::new();
    let base = &row.path;
    if row.kind == tr(CARGO.0) {
        for p in ["debug", "release"] {
            paths.push((KindOfUnit::Rust, base.join(p)));
        }
    } else if row.kind == tr("JetBrains 旧版本缓存") {
        paths.push((KindOfUnit::JetBrains, base.clone()));
    } else if name(base) == "_cacache" {
        paths.push((KindOfUnit::Npm, base.join("content-v2")));
    } else if name(base) == "http-v2" || name(base) == "http" {
        paths.push((KindOfUnit::Pip, base.clone()));
    } else if row.kind == tr("pip 缓存") {
        for p in ["http", "http-v2"] {
            paths.push((KindOfUnit::Pip, base.join(p)));
        }
    }
    for (kind, path) in paths {
        if !inside(scope, &path)
            || !eligible_root(scope, &path, rules)
            || !defined(kind, &path, disk)
        {
            continue;
        }
        let unit = match inspect(&path, kind, disk, rules, stop, live) {
            Ok(unit) => unit,
            Err(e) => {
                let reason = e.to_string();
                if let Some(r) = &mut row.review {
                    r.detail = format!("{reason}  ·  {}", r.detail);
                }
                continue;
            }
        };
        if unit.bytes > row.bytes || unit.files > row.count {
            continue;
        }
        row.bytes -= unit.bytes;
        row.count -= unit.files;
        let explanation = if kind == KindOfUnit::JetBrains {
            "仅回收同一产品旧版本的缓存或索引。再次启动旧版本需要重新索引。"
        } else if kind == KindOfUnit::Rust {
            "只处理已核实的完整构建配置。下次编译需要重建。"
        } else {
            "只处理校验通过的下载内容，不动项目依赖。离线安装可能失败，下次需要重新下载。"
        };
        let detail = format!(
            "{} 个文件  ·  {} 天未写入。{}",
            unit.files, unit.days, explanation
        );
        out.push(Item {
            path: path.clone(),
            kind: kind.title().into(),
            bytes: unit.bytes,
            advice: "可选，按目录回收",
            days: unit.days,
            count: unit.files,
            sample: path.clone(),
            review: Some(Review {
                detail,
                other: None,
                action: Some(review::unit(unit)),
                ..Default::default()
            }),
        });
    }
    if !out.is_empty() {
        row.sample = row.path.clone();
        row.advice = "其余内容，保留";
        if let Some(rev) = &mut row.review {
            rev.detail = format!(
                "其余 {} 个文件不参与清理，已排除单列的可选缓存。",
                row.count
            );
        }
    }
    out
}
pub(crate) fn apply(
    unit: &Unit,
    profile: &Path,
    stop: &AtomicBool,
    recycle: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    ensure!(unit.volume.valid(), "磁盘发生变化");
    let rules = Rules::read(profile)?;
    ensure!(
        eligible_root(&unit.volume.root, &unit.path, &rules) && !held(&unit.volume.root),
        "目录已受保护"
    );
    let (_handle, stamp, _, _) = meta(&unit.path, true)?;
    ensure!(unit.stamp == stamp, "目录已更换或修改");
    let new = inspect(
        &unit.path,
        unit.kind,
        &unit.volume,
        &rules,
        stop,
        catalog::processes().as_ref(),
    )?;
    ensure!(
        new.volume.same(&unit.volume)
            && new.stamp == unit.stamp
            && new.signature == unit.signature
            && new.path == unit.path
            && new.kind == unit.kind
            && new.files == unit.files
            && new.bytes == unit.bytes
            && !stop.load(Ordering::Acquire),
        "目录内容发生变化或已停止"
    );
    let rules = Rules::read(profile)?;
    ensure!(
        eligible_root(&unit.volume.root, &unit.path, &rules)
            && unit.volume.valid()
            && meta(&unit.path, true)?.1 == stamp
            && !unavailable(unit.kind, catalog::processes().as_ref())
            && !stop.load(Ordering::Acquire),
        "目标已变化或正在使用"
    );
    recycle(&unit.path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::AtomicUsize, time::Duration};
    struct Sandbox {
        root: PathBuf,
        disk: Disk,
        dir: PathBuf,
    }
    impl Sandbox {
        fn new() -> Self {
            static SERIAL: AtomicUsize = AtomicUsize::new(0);
            let root = env::temp_dir().join(format!(
                "volume-unit-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            let mut disk = volume_tag(&root).unwrap();
            disk.root = root.clone();
            let target = root.join("codex操作目录/cache/sandbox/target");
            let dir = target.join("debug");
            for leaf in [".fingerprint", "deps", "build", "incremental", "examples"] {
                fs::create_dir_all(dir.join(leaf)).unwrap();
            }
            for leaf in [".rustc_info.json", "CACHEDIR.TAG", "debug/.cargo-lock"] {
                fs::write(target.join(leaf), b"").unwrap();
            }
            fs::write(dir.join("deps/libsample-0123456789abcdef.rlib"), b"sample").unwrap();
            let f = Self { root, disk, dir };
            f.age();
            f
        }
        fn age(&self) {
            let mut todo = vec![self.root.clone()];
            while let Some(d) = todo.pop() {
                for entry in fs::read_dir(&d).unwrap() {
                    let e = entry.unwrap();
                    let path = e.path();
                    if path.is_dir() {
                        todo.push(path.clone());
                    }
                    let h = fs::OpenOptions::new()
                        .access_mode(0x100)
                        .custom_flags(0x02200000)
                        .open(path)
                        .unwrap();
                    h.set_modified(SystemTime::now() - Duration::from_secs(50 * 86400))
                        .unwrap();
                }
            }
        }
        fn check(&self) -> Result<Unit> {
            inspect(
                &self.dir,
                KindOfUnit::Rust,
                &self.disk,
                &Rules::default(),
                &AtomicBool::new(false),
                Some(&HashSet::new()),
            )
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            if self.root.parent() == Some(env::temp_dir().as_path())
                && plain_dir(&self.root)
                && name(&self.root).starts_with(&format!("volume-unit-{}-", std::process::id()))
            {
                let _ = fs::remove_dir_all(&self.root);
            }
        }
    }
    #[test]
    fn old_cache_is_opt_in_only_and_any_new_output_invalidates_it() {
        let s = Sandbox::new();
        let unit = s.check().unwrap();
        assert_eq!(unit.bytes, 6);
        let action = review::unit(unit.clone());
        assert!(action.directory());
        assert!(!action.suggested());
        let mut paths = HashSet::new();
        assert!(action.matching(&paths).is_none());
        paths.insert(s.dir.clone());
        assert!(action.matching(&paths).unwrap().directory());
        fs::write(s.dir.join("examples/demo.exe"), b"keep").unwrap();
        s.age();
        assert!(s.check().is_err());
        assert!(apply(
            &unit,
            &s.root.join("profile.json"),
            &AtomicBool::new(false),
            |_| panic!("must not recycle")
        )
        .is_err());
    }
    #[test]
    fn external_hardlink_or_keep_marker_blocks_entire_profile() {
        let s = Sandbox::new();
        let path = s.dir.join("deps/libsample-0123456789abcdef.rlib");
        fs::hard_link(&path, s.root.join("outside.rlib")).unwrap();
        s.age();
        assert!(s.check().is_err());
        let f = Sandbox::new();
        fs::write(f.dir.join("build/.zsdesk-keep"), b"").unwrap();
        f.age();
        assert!(f.check().is_err());
    }
    #[test]
    fn busy_tools_missing_markers_and_fresh_writes_fail_closed() {
        let s = Sandbox::new();
        assert!(unavailable(KindOfUnit::Rust, None));
        let live = HashSet::from(["rustc.exe".into()]);
        assert!(inspect(
            &s.dir,
            KindOfUnit::Rust,
            &s.disk,
            &Rules::default(),
            &AtomicBool::new(false),
            Some(&live)
        )
        .is_err());
        fs::write(
            s.dir.join("deps/libsample-0123456789abcdef.rlib"),
            b"changed",
        )
        .unwrap();
        assert!(s.check().is_err());
        let other = s.root.join("random/debug");
        assert!(!defined(KindOfUnit::Rust, &other, &s.disk));
    }
    #[test]
    fn package_rules_exclude_projects_and_unrecognized_content() {
        let hash = "a".repeat(124);
        assert!(shape(
            KindOfUnit::Npm,
            Path::new(&format!("content-v2/sha512/aa/bb/{hash}")),
            false
        ));
        for path in [
            "tmp/unpacked/package.json",
            "content-v2/source.js",
            "tmp/project",
            "index-v5/aa/bb/notes.docx",
        ] {
            assert!(!shape(KindOfUnit::Npm, Path::new(path), false));
        }
        assert!(shape(
            KindOfUnit::Pip,
            Path::new(&format!("a/a/a/a/a/{}.body", "a".repeat(56))),
            false
        ));
        assert!(!shape(
            KindOfUnit::Pip,
            Path::new("scripts/python.exe"),
            false
        ));
    }

    #[test]
    fn npm_content_excludes_project_tmp_and_refuses_cache_changes() {
        let s = Sandbox::new();
        let cache = s.root.join("codex操作目录/cache/npm/_cacache");
        for name in ["tmp/project", "index-v5", "content-v2/sha512/ab/cd"] {
            fs::create_dir_all(cache.join(name)).unwrap();
        }
        fs::write(cache.join("tmp/project/package.json"), b"unique").unwrap();
        let p = cache.join("content-v2/sha512/ab/cd").join("a".repeat(124));
        fs::write(&p, b"download").unwrap();
        s.age();
        let validate = |ps| {
            inspect(
                &cache.join("content-v2"),
                KindOfUnit::Npm,
                &s.disk,
                &Rules::default(),
                &AtomicBool::new(false),
                Some(ps),
            )
        };
        let ps = HashSet::from(["node.exe".into()]);
        let unit = validate(&ps).unwrap();
        assert_eq!(unit.bytes, 8);
        assert_eq!(unit.files, 1);
        let npm = HashSet::from(["npm.exe".into()]);
        assert!(validate(&npm).is_err());
        fs::write(&p, b"changed").unwrap();
        assert!(validate(&ps).is_err());
        assert!(cache.join("tmp/project/package.json").exists());
    }
}
