//! File-backed rules, separate from metadata-only development directory discovery.
use super::*;
use std::{
    collections::BTreeMap,
    io::Read,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT,
    },
};
const MIB: u64 = 1024 * 1024;
fn age(m: &fs::Metadata) -> Option<u64> {
    Some(m.modified().ok()?.elapsed().ok()?.as_secs() / 86400)
}
pub(super) fn installer(p: &Path, m: &fs::Metadata) -> bool {
    if m.len() < 4 * MIB || !age(m).is_some_and(|d| d >= 10) {
        return false;
    }
    let n = name(p);
    ["exe", "msi", "msix", "msixbundle"]
        .iter()
        .any(|ext| n.ends_with(&format!(".{ext}")))
        && [
            "setup",
            "installer",
            "update",
            "upgrade",
            "安装包",
            "升级包",
        ]
        .iter()
        .any(|token| n.contains(token))
}
fn single(p: PathBuf, kind: String, m: &fs::Metadata, advice: &'static str) -> Option<Item> {
    if !m.is_file() || !regular(m) || m.len() == 0 {
        return None;
    }
    Some(Item {
        review: None,
        path: p.clone(),
        kind,
        advice,
        days: age(m)?,
        count: 1,
        bytes: m.len(),
        sample: p,
    })
}
pub(super) fn recovery_file(p: &Path) -> bool {
    p.extension().is_some_and(|e| {
        ["bak", "sv$", "ac$"]
            .iter()
            .any(|v| e.eq_ignore_ascii_case(v))
    })
}
pub(super) fn recovery_hint(p: PathBuf, m: &fs::Metadata) -> Option<Item> {
    if !recovery_file(&p) {
        return None;
    }
    let kind = if p.extension()?.eq_ignore_ascii_case("bak") {
        "备份文件 (.bak)"
    } else {
        "AutoCAD 自动保存与临时文件"
    };
    let mut row = single(p, kind.into(), m, "可能用于恢复，仅提示")?;
    row.review = Some(Review {
        inspection: Inspection::CadRecovery,
        detail: "请先核对图纸和备份。自动保存及备份文件不参与回收。".into(),
        ..Default::default()
    });
    Some(row)
}
pub(super) fn large_item(p: PathBuf, m: &fs::Metadata) -> Option<Item> {
    if recovery_file(&p) {
        return recovery_hint(p, m);
    }
    if m.len() >= 512 * MIB {
        return single(p, tr("大文件").into(), m, "先核对文件用途");
    }
    if installer(&p, m) {
        return single(p, tr("旧安装包").into(), m, "核对版本和保留副本");
    }
    None
}
#[derive(Copy, Clone)]
enum Filter {
    Cache,
    Logs,
    Thumbnail,
    Temp,
    Dump,
    Setup,
}
impl Filter {
    fn accepts(self, p: &Path, m: &fs::Metadata, days: u64, recent: u16) -> bool {
        let n = name(p);
        match self {
            Self::Cache => !matches!(
                n.as_str(),
                "cachedir.tag" | ".gitignore" | ".keep" | ".gitkeep" | "lock"
            ),
            Self::Logs => {
                days >= u64::from(recent)
                    && [".log", ".log.gz", ".etl", ".log.old", ".log.1"]
                        .iter()
                        .any(|s| n.ends_with(s))
            }
            Self::Thumbnail => {
                (n.starts_with("thumbcache_") || n.starts_with("iconcache_")) && n.ends_with(".db")
            }
            Self::Temp => days >= 7 && (n.ends_with(".tmp") || n.ends_with(".temp")),
            Self::Dump => days >= u64::from(recent) && n.ends_with(".dmp"),
            Self::Setup => installer(p, m),
        }
    }
}
struct Bucket {
    root: PathBuf,
    kind: &'static str,
    advice: &'static str,
    filter: Filter,
    depth: u8,
}
fn bucket(
    b: Bucket,
    rules: &Rules,
    stop: &AtomicBool,
    stats: &mut Stats,
    budget: &mut usize,
) -> Option<Item> {
    if !allowed(&b.root, rules) {
        return None;
    }
    let mut todo = vec![(b.root.clone(), 0u8)];
    let (mut count, mut bytes, mut days, mut max, mut sample) = (0u64, 0u64, u64::MAX, 0u64, None);
    while let Some((p, depth)) = todo.pop() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if !plain_dir(&p) || held(&p) {
            stats.skipped += 1;
            continue;
        }
        stats.scanned += 1;
        let Ok(entries) = fs::read_dir(p) else {
            stats.skipped += 1;
            continue;
        };
        for entry in entries {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if *budget == 0 {
                stats.limited = true;
                return None;
            }
            *budget -= 1;
            let Ok(e) = entry else {
                stats.skipped += 1;
                continue;
            };
            let Ok(m) = e.metadata() else {
                stats.skipped += 1;
                continue;
            };
            let path = e.path();
            if !regular(&m)
                || (if matches!(b.filter, Filter::Thumbnail) && m.is_file() {
                    rules.excluded(&path)
                } else {
                    rules.blocked(&path)
                })
            {
                stats.skipped += 1;
                continue;
            }
            if m.is_dir() && depth < b.depth {
                todo.push((path, depth + 1));
            } else if m.is_file() && m.len() > 0 {
                let Some(d) = age(&m) else {
                    continue;
                };
                if !b.filter.accepts(&path, &m, d, rules.recent_days) {
                    continue;
                }
                bytes = bytes.checked_add(m.len())?;
                count += 1;
                days = days.min(d);
                if m.len() > max {
                    max = m.len();
                    sample = Some(path);
                }
            }
        }
    }
    Some(Item {
        review: None,
        path: b.root,
        kind: tr(b.kind).to_owned(),
        advice: b.advice,
        days,
        count,
        bytes,
        sample: sample?,
    })
}
pub(super) fn applications(
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    let mut groups = Vec::new();
    if let Some(a) = dirs::data_dir() {
        for (path, kind, filter, advice) in [
            (
                "Kingsoft/office6/cache",
                "WPS 缓存",
                Filter::Cache,
                "先在 WPS 内核对",
            ),
            (
                "Kingsoft/office6/log",
                "WPS 旧日志",
                Filter::Logs,
                "排查结束后再处理",
            ),
            (
                "Kingsoft/office6/update",
                "WPS 旧安装包",
                Filter::Setup,
                "核对版本和保留副本",
            ),
            (
                "Code/Cache",
                "VS Code 缓存",
                Filter::Cache,
                "退出应用后核对",
            ),
            (
                "Code/Code Cache",
                "VS Code 代码缓存",
                Filter::Cache,
                "退出应用后核对",
            ),
            (
                "Code/GPUCache",
                "VS Code GPU 缓存",
                Filter::Cache,
                "退出应用后核对",
            ),
            (
                "Code/logs",
                "VS Code 旧日志",
                Filter::Logs,
                "排查结束后再处理",
            ),
        ] {
            groups.push(Bucket {
                root: a.join(path),
                kind,
                filter,
                advice,
                depth: 4,
            });
        }
    }
    if let Some(a) = dirs::data_local_dir() {
        for (path, kind, filter, advice) in [
            ("Temp", "过期临时文件", Filter::Temp, "满 7 天，核对占用"),
            ("Temp", "旧安装包", Filter::Setup, "核对版本和保留副本"),
            (
                "CrashDumps",
                "应用崩溃转储",
                Filter::Dump,
                "排查结束后再处理",
            ),
            (
                "Microsoft/Windows/Explorer",
                "缩略图与图标缓存",
                Filter::Thumbnail,
                "交给系统管理",
            ),
        ] {
            groups.push(Bucket {
                root: a.join(path),
                kind,
                filter,
                advice,
                depth: 0,
            });
        }
    }
    let mut stats = Stats::default();
    let mut budget = 250_000;
    for group in groups {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Some(row) = bucket(group, rules, stop, &mut stats, &mut budget) {
            if !emit(Event::Hit(row)) {
                return Ok(());
            }
        }
    }
    if !drive::application_overview(rules, stop, &mut stats, &mut budget, emit) {
        return Ok(());
    }
    if !stop.load(Ordering::Relaxed) {
        emit(Event::Done(stats));
    }
    Ok(())
}
// A separate, explicit scan reads contents only after a size collision.
// Open without following a final reparse point or sharing writes. Skip all hard links.
pub(super) fn digest(
    p: &Path,
    expected: u64,
    stop: &AtomicBool,
    buffer: &mut [u8],
) -> Option<blake3::Hash> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(p)
        .ok()?;
    let m = file.metadata().ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
    if info.nNumberOfLinks != 1 || !m.is_file() || !regular(&m) || m.len() != expected {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    let mut read = 0u64;
    loop {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let n = file.read(buffer).ok()?;
        if n == 0 {
            break;
        }
        read += n as u64;
        hasher.update(&buffer[..n]);
    }
    (read == expected && file.metadata().ok()?.modified().ok()? == m.modified().ok()?)
        .then(|| hasher.finalize())
}
pub(super) fn protected_source(p: &Path) -> bool {
    chat_storage(p) || matches!(
        name(p).as_str(),
        "node_modules"
            | "target"
            | "site-packages"
            | ".venv"
            | ".cargo"
            | ".rustup"
            | ".gradle"
            | "obj"
            | "cmakefiles"
            | "jetbrains"
            | ".nuget"
            | ".dotnet"
            | "venv"
            | "backup"
            | "appdata"
            | "androidsdk"
    ) || [
        ".git",
        "Cargo.toml",
        "pyproject.toml",
        "pyvenv.cfg",
        "package.json",
        "CMakeLists.txt",
        "CMakeCache.txt",
        "build.gradle",
        "build.gradle.kts",
        ".rustc_info.json",
        "CACHEDIR.TAG",
        "conda-meta",
    ]
    .iter()
    .any(|n| !matches!(fs::symlink_metadata(p.join(n)),Err(e)if e.kind()==io::ErrorKind::NotFound))
}
pub(super) fn duplicates(
    root: &Path,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    duplicates_at(root, rules, None, stop, emit)
}
pub(super) fn duplicates_at(
    root: &Path,
    rules: &Rules,
    roots: Option<&[PathBuf]>,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    ensure!(
        roots.is_some() || super::review::safe_root(root, rules),
        "{}",
        tr("查重仅适用于本地普通目录，已排除项目、备份和开发环境")
    );
    let mut stats = Stats::default();
    let mut sizes = BTreeMap::<u64, Vec<PathBuf>>::new();
    let mut queue = drive::start_queue(root, roots, rules);
    let started = std::time::Instant::now();
    let mut count = 0;
    'dirs: while let Some((dir, depth)) = queue.pop_front() {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if stats.scanned >= MAX_DIRS || (roots.is_some() && started.elapsed().as_secs() >= 30) {
            stats.limited = true;
            break;
        }
        if !plain_dir(&dir) || held(&dir) || protected_source(&dir) {
            stats.skipped += 1;
            continue;
        }
        stats.scanned += 1;
        let Ok(entries) = fs::read_dir(&dir) else {
            stats.skipped += 1;
            continue;
        };
        for entry in entries {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            count += 1;
            if count > 250_000 {
                stats.limited = true;
                break 'dirs;
            }
            let Ok(e) = entry else {
                stats.skipped += 1;
                continue;
            };
            let Ok(meta) = e.metadata() else {
                stats.skipped += 1;
                continue;
            };
            let p = e.path();
            if !regular(&meta)
                || rules.blocked(&p)
                || meta.file_attributes() & 6 != 0
                || (roots.is_some() && drive::blocked(&p, rules))
            {
                stats.skipped += 1;
                continue;
            }
            if meta.is_dir() && depth < rules.depth {
                if queue.len() >= MAX_DIRS {
                    stats.limited = true;
                    continue;
                }
                queue.push_back((p, depth + 1));
            } else if meta.is_file() && meta.len() >= 32 * MIB && !recovery_file(&p) {
                let entries = sizes.entry(meta.len()).or_default();
                if entries.len() >= 80 {
                    stats.limited = true;
                } else {
                    entries.push(p);
                }
            }
        }
    }
    let mut budget = if roots.is_some() { 2 } else { 8 } * 1024 * MIB;
    let mut groups = 0;
    let mut results = 0;
    let mut checked = 0usize;
    let mut buf = vec![0u8; 1024 * 1024];
    'sizes: for (size, paths) in sizes.into_iter().rev().filter(|(_, v)| v.len() >= 2) {
        let mut matches = BTreeMap::<[u8; 32], Vec<Item>>::new();
        for p in paths {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if size > budget {
                stats.limited = true;
                break;
            }
            budget -= size;
            checked += 1;
            if !emit(Event::Progress(checked)) {
                return Ok(());
            }
            if !p
                .parent()
                .is_some_and(|d| allowed(d, rules) && !protected_source(d))
            {
                stats.skipped += 1;
                continue;
            }
            let Some(h) = digest(&p, size, stop, &mut buf) else {
                stats.skipped += 1;
                continue;
            };
            if let Ok(meta) = fs::symlink_metadata(&p) {
                if meta.len() == size {
                    if let Some(row) = single(p, String::new(), &meta, "内容相同，需核对") {
                        matches.entry(*h.as_bytes()).or_default().push(row);
                    }
                }
            }
        }
        for (hash, mut items) in matches.into_iter().filter(|(_, v)| v.len() > 1) {
            if groups >= 60 || results + items.len() > MAX_ROWS {
                stats.limited = true;
                break 'sizes;
            }
            groups += 1;
            results += items.len();
            items.sort_by(|a, b| a.days.cmp(&b.days).then_with(|| a.path.cmp(&b.path)));
            let keep = items[0].path.clone();
            for (i, mut item) in items.into_iter().enumerate() {
                item.review = Some(super::review::duplicate_review(
                    &item.path, &keep, hash, rules,
                ));
                item.kind = format!("{} {groups:02}", tr("重复组"));
                if i == 0 {
                    item.advice = "建议保留一份";
                }
                if !emit(Event::Hit(item)) {
                    return Ok(());
                }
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
    #[test]
    fn filtered_bucket_counts_only_matching_nonempty_files() {
        let root = env::temp_dir().join(format!("zsdesk-bucket-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (n, data) in [
            ("thumbcache_1.db", "abc"),
            ("iconcache_2.db", ""),
            ("thumbcache_3.db.bak", "backup"),
            ("other.db", "data"),
        ] {
            fs::write(root.join(n), data).unwrap();
        }
        let b = || Bucket {
            root: root.clone(),
            kind: "test",
            advice: "test",
            filter: Filter::Thumbnail,
            depth: 0,
        };
        let stop = AtomicBool::new(false);
        let row = bucket(
            b(),
            &Rules::default(),
            &stop,
            &mut Stats::default(),
            &mut 100,
        )
        .unwrap();
        assert_eq!((row.bytes, row.count), (3, 1));
        assert!(row.sample.ends_with("thumbcache_1.db"));
        fs::remove_file(root.join("thumbcache_1.db")).unwrap();
        assert!(bucket(
            b(),
            &Rules::default(),
            &stop,
            &mut Stats::default(),
            &mut 100
        )
        .is_none());
        for n in ["iconcache_2.db", "thumbcache_3.db.bak", "other.db"] {
            fs::remove_file(root.join(n)).unwrap();
        }
        fs::remove_dir(&root).unwrap();
    }
}
