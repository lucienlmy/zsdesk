use super::*;
type Root = (PathBuf, Option<Kind>, bool);
pub(super) fn roots(scope: &Path, rules: &Rules, example: bool) -> (Vec<PathBuf>, Vec<Root>) {
    if example {
        return (vec![scope.to_path_buf()], Vec::new());
    }
    let mut dev = Vec::new();
    let mut normal = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |p: PathBuf, hint: Option<Kind>, files: bool| {
        if !eligible_root(scope, &p, rules) || p.ancestors().any(chat_storage) {
            return;
        }
        if files
            && review::safe_root(&p, rules)
            && !normal
                .iter()
                .any(|q: &PathBuf| key(&p).starts_with(key(q)) || key(q).starts_with(key(&p)))
        {
            normal.push(p.clone());
        }
        if seen.insert(key(&p)) {
            dev.push((p, hint, true));
        }
    };
    // Verify known package locations before unrelated large project trees
    // consume the general development traversal budget.
    if rules.user_caches {
        let cache = scope.join("codex操作目录/cache");
        for n in [
            "npm/_cacache",
            "npm-downloads/_cacache",
            "pip/http-v2",
            "pip/http",
            "python-downloads/http-v2",
            "python-downloads/http",
        ] {
            let hint = if n.contains("npm") {
                Kind("npm 缓存", TOOL)
            } else {
                Kind("pip HTTP 缓存", TOOL)
            };
            add(cache.join(n).components().collect(), Some(hint), false);
        }
    }
    if let Some(doc) = dirs::document_dir() {
        add(doc.join("Codex"), None, false);
    }
    for p in [
        dirs::download_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
    ]
    .into_iter()
    .flatten()
    {
        add(p, None, true);
    }
    if rules.user_caches {
        for (p, h) in known_roots(Some(scope), rules) {
            add(p, h, false);
        }
    }
    for root in &rules.roots {
        add(root.clone(), None, false);
    }
    for name in [
        "codex操作目录/cache",
        "rust",
        "python",
        "project",
        "github",
        "code",
        "dev",
        "src",
        "projects",
        "workspace",
        "Downloads",
        "下载",
    ] {
        add(scope.join(name), None, matches!(name, "Downloads" | "下载"));
    }
    if let Ok(list) = fs::read_dir(scope) {
        for entry in list.flatten().take(2048) {
            if !entry
                .metadata()
                .is_ok_and(|m| m.is_dir() && regular(&m) && m.file_attributes() & 6 == 0)
            {
                continue;
            }
            let path = entry.path();
            let n = name(&path);
            if n.starts_with('.')
                || n.starts_with('$')
                || matches!(
                    n.as_str(),
                    "windows"
                        | "users"
                        | "programdata"
                        | "perflogs"
                        | "recovery"
                        | "program files"
                        | "program files (x86)"
                        | "windows.old"
                        | "documents and settings"
                        | "kingsoft"
                        | "wesingcache"
                        | "wegameapps"
                        | "codex操作目录"
                        | "appdata"
                        | "备份"
                        | "game"
                        | "games"
                        | "游戏"
                        | "winstore"
                        | "windowsapps"
                        | "wps cloud files"
                        | "onedrive"
                        | "云盘"
                        | "系统备份"
                )
            {
                continue;
            }
            let files = !matches!(
                n.as_str(),
                "rust"
                    | "python"
                    | "github"
                    | "code"
                    | "dev"
                    | "src"
                    | "project"
                    | "projects"
                    | "workspace"
                    | "node_modules"
                    | "cache"
                    | "temp"
                    | "tmp"
                    | "软件"
                    | "apps"
            );
            add(path, None, files);
        }
    }
    (normal, dev)
}
pub(super) fn system(
    d: &Disk,
    rules: &Rules,
    stop: &AtomicBool,
    stats: &mut Stats,
    emit: &mut impl FnMut(Event) -> bool,
) -> bool {
    let w = wide(&d.root);
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    if unsafe { SHQueryRecycleBinW(PCWSTR(w.as_ptr()), &mut info) }.is_ok() && info.i64NumItems > 0
    {
        let p = d.root.join("$Recycle.Bin");
        let n = info.i64NumItems as u64;
        if !emit(Event::Hit(Item {
            path: p.clone(),
            sample: p,
            bytes: info.i64Size.max(0) as u64,
            count: n,
            days: 0,
            kind: "本盘回收站".into(),
            advice: "不自动清空",
            review: Some(Review {
                action: None,
                other: None,
                detail: format!("本盘已有 {n} 项。请在 Windows 回收站单独核对，清空后不可撤销。"),
                ..Default::default()
            }),
        })) {
            return false;
        }
    }
    system_files(d, env_path("SystemRoot"), rules, stop, stats, emit)
}

pub(super) fn system_files(
    d: &Disk,
    windows: Option<PathBuf>,
    rules: &Rules,
    stop: &AtomicBool,
    stats: &mut Stats,
    emit: &mut impl FnMut(Event) -> bool,
) -> bool {
    if stop.load(Ordering::Acquire) {
        return false;
    }
    if d.system {
        // The system determines eligibility and size. Do not enumerate old profiles
        // or infer redundant drivers from names in DriverStore.
        let old = d.root.join("Windows.old");
        if !rules.excluded(&old) && !blocked(&old, rules) && plain_dir(&old) && !held(&old) {
            if !emit(Event::Hit(Item {
                path: old.clone(), sample: old, bytes: 0, count: 1, days: 0,
                kind: "Windows.old 以前的 Windows 安装".into(),
                advice: "清理后无法回退系统",
                review: Some(Review {
                    inspection: Inspection::Windows,
                    detail: "请先核对旧系统中的文件。打开磁盘清理后选“清理系统文件”，删除旧安装后无法回退。".into(),
                    ..Default::default()
                }),
            })) { return false; }
        }
        if let Some(dir) = windows.filter(|p| {
            p.parent().is_some_and(|parent| key(parent) == key(&d.root))
                && name(p) == "windows"
                && plain_dir(p)
                && !held(p)
                && !guarded(p, rules)
                && !rules.excluded(p)
        }) {
            let mut budget = 40000;
            let mut folders = vec![
                (dir.join("System32/spool/PRINTERS"), "打印临时文件", 0, "tmp"),
                (dir.join("SoftwareDistribution/Download"), "Windows 更新下载", 6, ""),
                (dir.join("Temp"), "Windows 临时文件", 0, "tmp"),
                (dir.join("Minidump"), "系统崩溃转储", 0, "dmp"),
                (dir.join("ServiceProfiles/NetworkService/AppData/Local/Microsoft/Windows/DeliveryOptimization/Cache"), "Windows 传递优化", 5, ""),
            ];
            let data = d.root.join("ProgramData/Microsoft/Windows");
            folders.push((
                data.join("DeliveryOptimization/Cache"),
                "Windows 传递优化",
                5,
                "",
            ));
            let local = dirs::data_local_dir().filter(|p| rules.user_caches && inside(&d.root, p));
            for base in std::iter::once(data).chain(local.map(|p| p.join("Microsoft/Windows"))) {
                for name in ["ReportArchive", "ReportQueue", "Temp"] {
                    folders.push((base.join("WER").join(name), "Windows 错误报告", 4, ""));
                }
            }
            for (root, kind, depth, ext) in folders {
                let root: PathBuf = root.components().collect();
                if stop.load(Ordering::Relaxed) {
                    return false;
                }
                if !inside(&d.root, &root)
                    || !root.strip_prefix(&d.root).is_ok_and(|p| {
                        let mut f = d.root.clone();
                        p.components().all(|c| {
                            f.push(c);
                            (key(&f) == key(&dir) || !rules.blocked(&f))
                                && plain_dir(&f)
                                && !held(&f)
                                && !blocked(&f, rules)
                                && !rules.excluded(&f)
                        })
                    })
                {
                    continue;
                }
                let mut todo = vec![(root.clone(), 0)];
                let mut bytes = 0u64;
                let mut count = 0;
                let mut latest = 0;
                let mut sample = None;
                while let Some((folder, k)) = todo.pop() {
                    if stop.load(Ordering::Acquire) {
                        return false;
                    }
                    if !plain_dir(&folder) || held(&folder) {
                        stats.skipped += 1;
                        continue;
                    }
                    let Ok(entries) = fs::read_dir(folder) else {
                        stats.skipped += 1;
                        continue;
                    };
                    for entry in entries.flatten() {
                        if stop.load(Ordering::Relaxed) {
                            return false;
                        }
                        if budget == 0 {
                            stats.limited = true;
                            break;
                        }
                        budget -= 1;
                        let Ok(m) = entry.metadata() else { continue };
                        let p = entry.path();
                        if !regular(&m) || rules.blocked(&p) || blocked(&p, rules) {
                            continue;
                        }
                        if m.is_dir() && k < depth {
                            todo.push((p, k + 1));
                            continue;
                        }
                        if !m.is_file()
                            || m.len() == 0
                            || (!ext.is_empty()
                                && !p.extension().is_some_and(|v| v.eq_ignore_ascii_case(ext)))
                        {
                            continue;
                        }
                        let days = m
                            .modified()
                            .ok()
                            .and_then(|x| x.elapsed().ok())
                            .map_or(0, |v| v.as_secs() / 86400);
                        if !ext.is_empty() && days < 7 {
                            continue;
                        }
                        latest = if count == 0 { days } else { days.min(latest) };
                        count += 1;
                        bytes = bytes.saturating_add(m.len());
                        sample = Some(p);
                    }
                }
                if let Some(sample) = sample {
                    if !emit(Event::Hit(Item {
                        path: root, kind: kind.into(), count, days: latest, bytes, sample,
                        advice: "仅查看，系统维护",
                        review: Some(Review {
                            inspection: if ext.is_empty() { Inspection::Windows } else { Inspection::Ordinary },
                            detail: format!("{count} 个文件，最近写入 {latest} 天前。仅统计占用，可清理量由 Windows 评估。"),
                            ..Default::default()
                        }),
                    })) { return false; }
                }
            }
        }
    }
    true
}
fn build_rule(row: &Item) -> Option<Rule> {
    let (kind, label, owners, depth) = if row.kind == tr(".NET 中间构建文件") {
        (
            Filter::DotNet,
            ".NET 旧构建缓存",
            &[
                "dotnet", "devenv", "msbuild", "rider", "csc.", "vbc.", "vstest",
            ][..],
            2,
        )
    } else if row.kind == tr("CMake 构建缓存") {
        (
            Filter::CMake,
            "CMake 旧配置日志",
            &[
                "cmake", "ctest", "ninja", "msbuild", "devenv", "clion", "make.", "nmake.",
            ][..],
            0,
        )
    } else {
        return None;
    };
    Some(Rule {
        extended: false,
        root: row.path.clone(),
        kind,
        label,
        owners,
        depth,
    })
}
pub(super) fn development(
    disk: &Disk,
    scope: &Path,
    rules: &Rules,
    dev: Vec<Root>,
    stop: &AtomicBool,
    stats: &mut Stats,
    emit: &mut impl FnMut(Event) -> bool,
) -> Result<()> {
    let mut seen = HashSet::new();
    let mut budget = MAX_ENTRIES;
    let live = catalog::processes();
    let started = Instant::now();
    for (i, (root, hint, _)) in dev.into_iter().enumerate() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if budget == 0 || stats.scanned > MAX_DIRS || started.elapsed().as_secs() >= 45 {
            stats.limited = true;
            break;
        }
        if !eligible_root(scope, &root, rules) {
            continue;
        }
        if !emit(Event::Progress(i + 1)) {
            break;
        }
        let mut cfg = rules.clone();
        cfg.depth = if name(&root) == "codex" {
            cfg.depth.max(6)
        } else {
            cfg.depth.max(4)
        };
        cfg.roots = vec![root.clone()];
        cfg.user_caches = false;
        // Only the selected volume is passed into discovery; never enumerate a different user cache.
        let candidates = if let Some(Kind(label, advice)) = hint {
            vec![Candidate {
                path: root.clone(),
                kind: tr(label).into(),
                advice,
                marker: None,
            }]
        } else {
            let mut st = Stats::default();
            let items = discover(&cfg, Some(&root), stop, &mut st, &mut |ev| match ev {
                Event::Hit(row) if inside(scope, &row.path) && !blocked(&row.path, rules) => {
                    emit(Event::Hit(row))
                }
                Event::Progress(n) => emit(Event::Progress(n)),
                _ => true,
            })?;
            stats.scanned += st.scanned;
            stats.limited |= st.limited;
            stats.skipped += st.skipped;
            items
        };
        for candidate in candidates {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            if started.elapsed().as_secs() >= 45 || budget == 0 {
                stats.limited = true;
                break;
            }
            if !eligible_root(scope, &candidate.path, rules) || !seen.insert(key(&candidate.path)) {
                continue;
            }
            let Some(mut row) = measure(&candidate, rules, stop, &mut budget) else {
                stats.skipped += 1;
                continue;
            };
            if row.kind == tr(CARGO.0) {
                row.advice = if row.days >= 30 {
                    "旧构建，核对用途"
                } else {
                    "近期构建，保留"
                };
            }
            let note = if row.kind == tr(CARGO.0) {
                "保留独有程序、库和正在使用的构建。不要零散删除依赖或指纹。"
            } else {
                "仅统计空间，不自动删除开发环境或共享依赖。"
            };
            row.review = Some(Review {
                action: None,
                other: None,
                detail: format!(
                    "{} 个文件 · 最近写入 {} 天前 · {}",
                    row.count, row.days, note
                ),
                ..Default::default()
            });
            for extra in recoverable::collect(&mut row, scope, disk, rules, stop, live.as_ref()) {
                if !emit(Event::Hit(extra)) {
                    return Ok(());
                }
            }
            if let Some(spec) = build_rule(&row) {
                if let Some(mut extra) = inventory(
                    &spec,
                    scope,
                    disk,
                    rules,
                    live.as_ref(),
                    stop,
                    stats,
                    &mut budget,
                )
                .filter(|x| {
                    x.review.as_ref().is_some_and(|r| r.action.is_some())
                        && x.bytes <= row.bytes
                        && x.count <= row.count
                }) {
                    // Keep only the remaining build tree in the protected total.
                    extra.path = extra.sample.clone();
                    row.bytes -= extra.bytes;
                    row.count -= extra.count;
                    row.sample = row.path.clone();
                    row.review = Some(skipped_detail(format!(
                        "另有 {} 个构建文件受保护。",
                        row.count
                    )));
                    if !emit(Event::Hit(extra)) {
                        return Ok(());
                    }
                }
            }
            if row.bytes > 0 && candidate.path.starts_with(&disk.root) && !emit(Event::Hit(row)) {
                return Ok(());
            }
        }
    }
    Ok(())
}
