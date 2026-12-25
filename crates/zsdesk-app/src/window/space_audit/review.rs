//! Explicit local scans. A recycle request must be confirmed and revalidated independently.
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
#[path = "zip_review.rs"]
mod archive;
#[path = "versions.rs"]
mod versions;
const GIB: u64 = 1024 * 1024 * 1024;
const READ_LIMIT: u64 = 12 * GIB;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) len: u64,
    pub(super) time: SystemTime,
    pub(super) volume: u32,
    pub(super) id: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Proof {
    Zip,
    Maintenance(std::sync::Arc<drive::Plan>),
    Unit(std::sync::Arc<drive::recoverable::Unit>),
    Version {
        keep: PathBuf,
        hash: blake3::Hash,
        version: bool,
    },
}
#[derive(Clone, Debug)]
pub(in super::super) struct Action {
    path: PathBuf,
    stamp: Stamp,
    proof: Proof,
}
#[derive(Clone, Debug, Default)]
pub(in super::super) enum Inspection {
    #[default]
    Ordinary,
    Attachments(std::sync::Arc<[(PathBuf, u64)]>),
    Windows,
    CadRecovery,
}
#[derive(Clone, Debug, Default)]
pub(in super::super) struct Review {
    pub inspection: Inspection,
    pub detail: String,
    pub other: Option<PathBuf>,
    pub action: Option<Action>,
}
pub(super) fn pinned_file(path: &Path) -> bool {
    versions::pinned(path)
}
pub(super) fn batch(path: PathBuf, stamp: Stamp, plan: std::sync::Arc<drive::Plan>) -> Action {
    Action {
        path,
        stamp,
        proof: Proof::Maintenance(plan),
    }
}
pub(super) fn unit(proof: drive::recoverable::Unit) -> Action {
    Action {
        path: proof.path.clone(),
        stamp: proof.stamp.clone(),
        proof: Proof::Unit(std::sync::Arc::new(proof)),
    }
}
impl Action {
    pub(in super::super) fn maintenance(&self) -> bool {
        matches!(self.proof, Proof::Maintenance(_))
    }
    pub(in super::super) fn caution(&self) -> Option<&'static str> {
        match &self.proof {
            Proof::Maintenance(p) => p.warning(),
            Proof::Unit(unit) if unit.kind == drive::recoverable::KindOfUnit::JetBrains => {
                Some("旧版本的缓存或索引将整组回收，再次启动该版本时需要重新索引。")
            }
            Proof::Unit(_) => {
                Some("整组缓存将移入回收站，可能需要重新编译或联网下载，请确认无需离线使用。")
            }
            Proof::Zip => Some("将回收已核对的压缩包，保留解压后的文件。"),
            Proof::Version { .. } => Some("将回收内容相同的副本或旧版本，保留对照文件。"),
        }
    }
    pub(in super::super) fn directory(&self) -> bool {
        matches!(self.proof, Proof::Unit(_))
    }
    pub(in super::super) fn members(&self) -> Option<Vec<(PathBuf, u64)>> {
        if let Proof::Maintenance(plan) = &self.proof {
            Some(plan.entries())
        } else {
            None
        }
    }
    pub(in super::super) fn matching(&self, selected: &HashSet<PathBuf>) -> Option<Self> {
        if let Proof::Maintenance(plan) = &self.proof {
            let (plan, stamp) = plan.select(selected)?;
            Some(batch(self.path.clone(), stamp, std::sync::Arc::new(plan)))
        } else {
            selected.contains(&self.path).then(|| self.clone())
        }
    }
    pub(in super::super) fn suggested(&self) -> bool {
        matches!(&self.proof,Proof::Maintenance(plan) if plan.recommended())
    }
    pub(in super::super) fn units(&self) -> usize {
        match &self.proof {
            Proof::Maintenance(plan) => plan.len(),
            _ => 1,
        }
    }
    pub(in super::super) fn path(&self) -> &Path {
        if let Proof::Maintenance(plan) = &self.proof {
            if let Some(p) = plan.single_path() {
                return p;
            }
        }
        &self.path
    }
}
pub(super) fn open_file(p: &Path, moving: bool) -> Result<(fs::File, Stamp)> {
    ensure!(
        !database(p) && !files::recovery_file(p),
        "数据库或恢复文件受保护"
    );
    let mut opts = fs::OpenOptions::new();
    opts.read(true)
        .share_mode(if moving { 5 } else { 1 })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    let f = opts.open(p)?;
    let m = f.metadata()?;
    ensure!(
        regular(&m) && m.is_file() && m.file_attributes() & 6 == 0,
        "非本地普通文件"
    );
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }?;
    ensure!(info.nNumberOfLinks == 1, "已跳过硬链接");
    Ok((
        f,
        Stamp {
            len: m.len(),
            time: m.modified()?,
            volume: info.dwVolumeSerialNumber,
            id: ((info.nFileIndexHigh as u64) << 32) | u64::from(info.nFileIndexLow),
        },
    ))
}
fn fingerprint(
    input: &mut impl Read,
    len: u64,
    stop: &AtomicBool,
    budget: &mut u64,
) -> Result<blake3::Hash> {
    ensure!(len <= *budget, "已达内容校验上限");
    *budget -= len;
    let mut bytes = 0u64;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 65536];
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "已停止");
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(bytes <= len, "长度发生变化");
        hasher.update(&buf[..n]);
    }
    ensure!(bytes == len, "文件长度不完整");
    Ok(hasher.finalize())
}
pub(super) fn guarded(path: &Path, rules: &Rules) -> bool {
    let k = key(path);
    rules.protect.iter().any(|p| k.starts_with(p))
        || path.ancestors().any(|p| {
            matches!(
                name(p).as_str(),
                "资料" | "方案" | "归档" | "签章" | "备份" | "backup" | "正式成果" | "原件"
            )
        })
}
fn project(path: &Path) -> bool {
    files::protected_source(path)
        || matches!(
            name(path).as_str(),
            "__pycache__" | "dist" | "build" | "vendor" | ".idea" | ".vs" | "packages"
        )
}
pub(super) fn safe_root(root: &Path, rules: &Rules) -> bool {
    allowed(root, rules)
        && !root
            .ancestors()
            .take_while(|p| !bundled_demo(root) || bundled_demo(p))
            .filter(|p| p.file_name().is_some())
            .any(project)
}
fn row(
    p: PathBuf,
    m: &fs::Metadata,
    kind: String,
    advice: &'static str,
    count: u64,
    review: Review,
) -> Item {
    let days = m
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map_or(0, |d| d.as_secs() / 86400);
    Item {
        sample: p.clone(),
        path: p,
        kind,
        advice,
        count,
        days,
        bytes: m.len(),
        review: Some(review),
    }
}
struct Job<'a> {
    rules: &'a Rules,
    stop: &'a AtomicBool,
    emit: &'a mut dyn FnMut(Event) -> bool,
    stats: Stats,
    emitted: usize,
    budget: u64,
    group: usize,
    visited: usize,
}
impl Job<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    fn push(&mut self, item: Item) -> bool {
        if self.stopped() {
            return false;
        }
        if self.emitted >= MAX_ROWS {
            self.stats.limited = true;
            return false;
        }
        self.emitted += 1;
        (self.emit)(Event::Hit(item))
    }
}
pub(super) fn run(
    root: &Path,
    mode: Mode,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    run_at(root, mode, rules, None, stop, emit)
}
pub(super) fn run_at(
    root: &Path,
    mode: Mode,
    rules: &Rules,
    roots: Option<&[PathBuf]>,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    ensure!(
        roots.is_some() || safe_root(root, rules),
        "{}",
        tr("请选择普通本地目录，项目、链接、备份和排除目录不参与此项扫描")
    );
    let mut job = Job {
        rules,
        stop,
        emit,
        stats: Stats::default(),
        emitted: 0,
        budget: if roots.is_some() { 2 * GIB } else { READ_LIMIT },
        group: 0,
        visited: 0,
    };
    let mut todo = drive::start_queue(root, roots, rules);
    let started = std::time::Instant::now();
    'scan: while let Some((p, depth)) = todo.pop_front() {
        if job.stopped() {
            return Ok(());
        }
        if job.stats.scanned >= MAX_DIRS
            || job.emitted >= MAX_ROWS
            || (roots.is_some() && started.elapsed().as_secs() >= 30)
        {
            job.stats.limited = true;
            break;
        }
        if !plain_dir(&p) || held(&p) || project(&p) || rules.blocked(&p) {
            job.stats.skipped += 1;
            continue;
        }
        job.stats.scanned += 1;
        if job.stats.scanned == 1 || job.stats.scanned % 32 == 0 {
            if !(job.emit)(Event::Progress(job.stats.scanned)) {
                return Ok(());
            }
        }

        let Ok(entries) = fs::read_dir(&p) else {
            job.stats.skipped += 1;
            continue;
        };
        let mut groups = BTreeMap::new();
        let mut archives = Vec::new();
        let mut incomplete = false;
        for entry in entries {
            if job.stopped() {
                return Ok(());
            }
            job.visited += 1;
            if job.visited > 250_000 {
                job.stats.limited = true;
                break 'scan;
            }
            let Ok(e) = entry else {
                job.stats.skipped += 1;
                incomplete = true;
                continue;
            };
            let Ok(m) = e.metadata() else {
                job.stats.skipped += 1;
                incomplete = true;
                continue;
            };
            let path = e.path();
            if !regular(&m)
                || m.file_attributes() & 6 != 0
                || rules.blocked(&path)
                || (roots.is_some() && drive::blocked(&path, rules))
            {
                continue;
            }
            if m.is_dir() {
                if depth < rules.depth {
                    if todo.len() < MAX_DIRS {
                        todo.push_back((path.clone(), depth + 1));
                    } else {
                        job.stats.limited = true;
                    }
                }
                if mode == Mode::Versions && !held(&path) && !project(&path) {
                    versions::insert(&mut groups, path, m, rules);
                }
            } else if m.is_file() && m.len() > 0 {
                if files::recovery_file(&path) {
                    if mode == Mode::Versions {
                        if let Some(row) = files::recovery_hint(path, &m) {
                            if !job.push(row) {
                                break 'scan;
                            }
                        }
                    }
                } else if mode == Mode::Zip
                    && path
                        .extension()
                        .is_some_and(|v| v.eq_ignore_ascii_case("zip"))
                {
                    if archives.len() < MAX_ROWS {
                        archives.push((path, m));
                    } else {
                        job.stats.limited = true;
                    }
                } else if mode == Mode::Versions {
                    versions::insert(&mut groups, path, m, rules);
                }
            }
        }
        if mode == Mode::Versions && !incomplete {
            versions::groups(groups, &mut job);
        }
        for (path, m) in archives {
            if job.stopped() {
                return Ok(());
            }
            if !(job.emit)(Event::Progress(job.emitted + 1)) {
                return Ok(());
            }
            let hit = archive::inspect(&path, &m, rules, stop, &mut job.budget);
            if job.budget == 0 {
                job.stats.limited = true;
            }
            if !job.push(hit) {
                break 'scan;
            }
        }
    }
    if !stop.load(Ordering::Relaxed) {
        (job.emit)(Event::Done(job.stats));
    }
    Ok(())
}

// Win32 file APIs accept forward slashes, but SHCreateItemFromParsingName
// rejects mixed separators with E_INVALIDARG. Preserve every other UTF-16
// unit, without canonicalizing paths or traversing reparse points.
fn shell_name(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .map(|u| if u == b'/' as u16 { b'\\' as u16 } else { u })
        .chain(Some(0))
        .collect()
}
fn recycle_file(
    path: &std::path::Path,
) -> windows::core::Result<windows::Win32::UI::Shell::IShellItem> {
    use windows::{core::PCWSTR, Win32::UI::Shell::*};
    let wide = shell_name(path);
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
        let parent = item.GetParent()?;
        let source: ITransferSource = parent.BindToHandler(None, &BHID_Transfer)?;
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
        source.RecycleItem(&item, &bin, TSF_NORMAL.0 as u32)
    }
}
// Keep the source open without sharing writes. The shell must be able to rename
// it into the system recycle bin. There is deliberately no permanent fallback.
pub(in super::super) fn apply_choice(
    profile: &Path,
    a: &Action,
    stop: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> (usize, usize, Option<String>, u64) {
    if let Proof::Maintenance(plan) = &a.proof {
        return drive::apply_plan(plan, profile, stop, recycle_one, progress);
    }
    let result = if let Proof::Unit(unit) = &a.proof {
        drive::recoverable::apply(unit, profile, stop, recycle_one).map(|_| unit.bytes)
    } else {
        validate_and_recycle(profile, a, stop, recycle_one).map(|_| a.stamp.len)
    };
    match result {
        Ok(bytes) => (1, 0, None, bytes),
        Err(e) => (0, 1, Some(format!("{e:#}")), 0),
    }
}
#[cfg(test)]
fn apply(profile: &Path, a: &Action, stop: &AtomicBool) -> Result<()> {
    validate_and_recycle(profile, a, stop, recycle_one)
}
fn recycle_one(path: &Path) -> Result<()> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    let _apartment = Apartment;
    let _recycled = recycle_file(path).context("Windows 未能回收文件")?;
    ensure!(
        matches!(fs::symlink_metadata(path),Err(e) if e.kind()==io::ErrorKind::NotFound),
        "文件仍在原处，请重新扫描"
    );
    Ok(())
}
fn validate_and_recycle(
    profile: &Path,
    a: &Action,
    stop: &AtomicBool,
    recycle: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let rules = Rules::read(profile)?;
    let p = &a.path;
    let parent = p.parent().context("父目录无效")?;
    ensure!(
        safe_root(parent, &rules)
            && !rules.blocked(p)
            && !guarded(p, &rules)
            && !versions::pinned(p),
        "目录受保护或路径已改变"
    );
    let (mut input, stamp) = open_file(p, true)?;
    ensure!(stamp == a.stamp, "文件已经变化，请重新扫描");
    let mut budget = READ_LIMIT;
    let mut hold = None;
    match &a.proof {
        Proof::Maintenance(_) | Proof::Unit(_) => anyhow::bail!("按清理组逐项复核"),
        Proof::Zip => {
            let check = archive::compare(p, &input, &rules, stop, &mut budget)?;
            ensure!(check.exact(), "解压文件发生变化，请重新对照");
        }
        Proof::Version {
            keep,
            hash,
            version,
        } => {
            ensure!(
                keep != p
                    && keep.parent().is_some_and(|d| safe_root(d, &rules))
                    && !rules.blocked(keep),
                "保留文件的位置已改变"
            );
            let (mut file, reference) = open_file(keep, false)?;
            ensure!(
                reference.len == stamp.len
                    && fingerprint(&mut file, reference.len, stop, &mut budget)? == *hash
                    && fingerprint(&mut input, stamp.len, stop, &mut budget)? == *hash,
                "保留文件或副本的内容已变化"
            );
            if *version {
                ensure!(
                    keep.parent() == Some(parent) && versions::still_surplus(p, &rules, stop)?,
                    "版本数量或排序已变化，请重新扫描"
                );
            }
            hold = Some(file);
        }
    }
    ensure!(
        !stop.load(Ordering::Relaxed)
            && safe_root(parent, &rules)
            && open_file(p, true)?.1 == stamp,
        "已停止或文件已经变化"
    );
    let result = recycle(p);
    drop(hold);
    drop(input);
    result
}
pub(super) fn duplicate_review(path: &Path, keep: &Path, hash: [u8; 32], rules: &Rules) -> Review {
    let action = if path == keep || guarded(path, rules) || versions::pinned(path) {
        None
    } else {
        open_file(path, false).ok().map(|(_, stamp)| Action {
            path: path.to_owned(),
            stamp,
            proof: Proof::Version {
                keep: keep.to_owned(),
                hash: blake3::Hash::from_bytes(hash),
                version: false,
            },
        })
    };
    Review {
        detail: format!("{}  {}", tr("保留文件"), keep.display()),
        other: (path != keep).then(|| keep.to_owned()),
        action,
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;

#[cfg(test)]
pub(super) fn plan_for_test(a: &Action) -> Option<std::sync::Arc<drive::Plan>> {
    if let Proof::Maintenance(p) = &a.proof {
        Some(p.clone())
    } else {
        None
    }
}
