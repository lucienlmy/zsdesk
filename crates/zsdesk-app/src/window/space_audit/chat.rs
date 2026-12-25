//! Read-only attachment inventory. This module never builds an Action, reads
//! file contents, or traverses a whole account (which can include message DBs).
use super::*;
use std::collections::BTreeMap;

type Layout = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
const LAYOUTS: &[Layout] = &[
    (
        "WeChat Files",
        "微信 3.x",
        &[
            ("FileStorage/File", "文件"),
            ("FileStorage/Image", "图片"),
            ("FileStorage/Video", "视频"),
            ("FileStorage/MsgAttach", "附件"),
        ],
    ),
    (
        "xwechat_files",
        "微信 4.x",
        &[
            ("msg/file", "文件"),
            ("msg/video", "视频"),
            ("msg/attach", "附件"),
            ("msg/image", "图片"),
        ],
    ),
    (
        "WXWork",
        "企业微信",
        &[
            ("Cache/File", "文件"),
            ("Cache/Image", "图片"),
            ("Cache/Video", "视频"),
        ],
    ),
    (
        "Tencent Files",
        "QQ",
        &[
            ("FileRecv", "文件"),
            ("Image", "图片"),
            ("Video", "视频"),
            ("nt_qq/nt_data/Pic", "图片"),
            ("nt_qq/nt_data/Video", "视频"),
            ("nt_qq/nt_data/File", "文件"),
        ],
    ),
    (
        "DingTalk",
        "钉钉",
        &[
            ("File", "文件"),
            ("Image", "图片"),
            ("Video", "视频"),
            ("DingTalk Files", "文件"),
        ],
    ),
    ("DingTalk Files", "钉钉", &[("", "文件")]),
    ("Feishu Files", "飞书", &[("", "文件")]),
    ("Lark Files", "飞书", &[("", "文件")]),
    ("钉钉", "钉钉", &[("", "文件")]),
    ("飞书", "飞书", &[("", "文件")]),
    (
        "Feishu",
        "飞书",
        &[
            ("Downloads", "文件"),
            ("File", "文件"),
            ("Image", "图片"),
            ("Video", "视频"),
        ],
    ),
    (
        "Lark",
        "飞书",
        &[
            ("Downloads", "文件"),
            ("File", "文件"),
            ("Image", "图片"),
            ("Video", "视频"),
        ],
    ),
];

pub(in super::super) fn selected_folder(
    folder: &Path,
    rules: &Rules,
    stop: &AtomicBool,
    emit: &mut impl FnMut(Event) -> bool,
) -> bool {
    let Some((_, app, layout)) = LAYOUTS
        .iter()
        .find(|(dir, _, _)| name(folder).eq_ignore_ascii_case(dir))
    else {
        return false;
    };
    let Some(parent) = folder.parent() else {
        return false;
    };
    let mut stats = Stats::default();
    if emit(Event::Stage(Mode::Applications))
        && inventory(
            parent,
            vec![(folder.to_owned(), *app, *layout)],
            rules,
            stop,
            &mut stats,
            emit,
        )
        && !stop.load(Ordering::Relaxed)
    {
        emit(Event::Done(stats));
    }
    true
}

fn month(value: &str) -> Option<String> {
    let v = value.as_bytes();
    let digits = match v.len() {
        6 => value.to_owned(),
        7 if matches!(v[4], b'-' | b'_') && value.is_ascii() => {
            format!("{}{}", &value[..4], &value[5..])
        }
        _ => return None,
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (y, m) = digits.split_at(4);
    (("1990"..="2099").contains(&y) && ("01"..="12").contains(&m)).then(|| format!("{y}-{m}"))
}

fn media_kind(path: &Path, hint: &'static str) -> Option<&'static str> {
    let n = name(path);
    if n.starts_with('.')
        || n.starts_with("~$")
        || n.ends_with(".tmp")
        || n.ends_with(".log")
        || n.ends_with(".ini")
        || n.ends_with(".part")
        || n.ends_with(".download")
        || n.ends_with(".crdownload")
        || files::recovery_file(path)
    {
        return None;
    }
    match n.rsplit_once('.').map(|(_, ext)| ext) {
        Some("jpg" | "jpeg" | "png" | "webp" | "bmp" | "heic" | "gif" | "avif") => Some("图片"),
        Some("mp4" | "mkv" | "mov" | "wmv" | "flv" | "webm" | "avi" | "m4v") => Some("视频"),
        _ if hint != "附件" => Some(hint),
        _ => path.ancestors().find_map(|p| match name(p).as_str() {
            "img" | "image" | "thumb" | "pic" => Some("图片"),
            "video" => Some("视频"),
            "file" => Some("文件"),
            _ => None,
        }),
    }
}

pub(super) fn scan(
    scope: &Path,
    rules: &Rules,
    stop: &AtomicBool,
    stats: &mut Stats,
    emit: &mut impl FnMut(Event) -> bool,
) -> bool {
    let mut bases = vec![scope.to_owned()];
    bases.extend(
        [dirs::document_dir(), dirs::download_dir()]
            .into_iter()
            .flatten(),
    );
    bases.extend(rules.roots.iter().cloned());
    let mut roots = Vec::new();
    for base in bases
        .iter()
        .filter(|p| p.as_path() == scope || inside(scope, p))
    {
        for &(dir, app, layout) in LAYOUTS {
            let path = if name(base).eq_ignore_ascii_case(dir) {
                base.clone()
            } else {
                base.join(dir)
            };
            roots.push((path, app, layout));
        }
    }
    if let Some(local) = dirs::data_local_dir().filter(|p| inside(scope, p)) {
        for (dir, app) in [("DingTalk", "钉钉"), ("Feishu", "飞书"), ("Lark", "飞书")] {
            roots.push((
                local.join(dir),
                app,
                &[
                    ("User Data/Downloads", "文件"),
                    ("User Data/Image", "图片"),
                    ("User Data/Video", "视频"),
                ][..],
            ));
        }
    }
    inventory(scope, roots, rules, stop, stats, emit)
}

type Source = (
    PathBuf,
    &'static str,
    &'static [(&'static str, &'static str)],
);
fn inventory(
    scope: &Path,
    roots: Vec<Source>,
    rules: &Rules,
    stop: &AtomicBool,
    stats: &mut Stats,
    emit: &mut impl FnMut(Event) -> bool,
) -> bool {
    let mut groups = BTreeMap::<(&str, String, &str), Vec<(PathBuf, u64)>>::new();
    let mut seen = HashSet::new();
    let mut visited = HashSet::new();
    let mut budget = 100_000usize;
    'roots: for (container, app, layouts) in roots {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let safe = |p: &Path| {
            inside(scope, p)
                && !blocked(p, rules)
                && checked_path(p, rules, Some(&container))
                && !protected_marker(p)
        };
        if !safe(&container) || !seen.insert(key(&container)) {
            continue;
        }
        let mut accounts = vec![container.clone()];
        if !layouts.iter().any(|(rel, _)| rel.is_empty()) {
            if let Ok(entries) = fs::read_dir(&container) {
                for (index, e) in entries.take(257).enumerate() {
                    if index == 256 {
                        stats.limited = true;
                        break;
                    }
                    let Ok(e) = e else {
                        stats.skipped += 1;
                        continue;
                    };
                    if stop.load(Ordering::Relaxed) {
                        return false;
                    }
                    if e.file_type().is_ok_and(|t| t.is_dir())
                        && !database(&e.path())
                        && safe(&e.path())
                    {
                        accounts.push(e.path());
                    }
                }
            }
        }
        let mut todo = Vec::new();
        for base in accounts {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            for &(rel, hint) in layouts.iter().rev() {
                let root: PathBuf = base.join(rel).components().collect();
                if safe(&root) {
                    todo.push((root, hint, 0u8, None::<String>));
                }
            }
        }
        while let Some((dir, hint, depth, period)) = todo.pop() {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            if !visited.insert(key(&dir)) || !safe(&dir) {
                continue;
            }
            stats.scanned += 1;
            let Ok(entries) = fs::read_dir(&dir) else {
                stats.skipped += 1;
                continue;
            };
            for e in entries {
                if stop.load(Ordering::Relaxed) {
                    return false;
                }
                if budget == 0 {
                    stats.limited = true;
                    break 'roots;
                }
                budget -= 1;
                let Ok(e) = e else {
                    stats.skipped += 1;
                    continue;
                };
                let p = e.path();
                if rules.blocked(&p) || blocked(&p, rules) || !local(&p) {
                    continue;
                }
                let Ok(m) = e.metadata() else {
                    stats.skipped += 1;
                    continue;
                };
                if !regular(&m) || m.file_attributes() & 6 != 0 {
                    continue;
                }
                if m.is_dir() {
                    if depth < 6 && todo.len() < 4096 {
                        let next = month(&name(&p)).or_else(|| period.clone());
                        todo.push((p, hint, depth + 1, next));
                    } else {
                        stats.limited = true;
                    }
                    continue;
                }
                if !m.is_file() || m.len() == 0 {
                    continue;
                }
                let Some(kind) = media_kind(&p, hint) else {
                    continue;
                };
                let when = period.clone().or_else(|| {
                    let local = crate::quick_search::details::date(m.last_write_time());
                    month(local.get(..7)?)
                });
                let Some(when) = when else {
                    stats.skipped += 1;
                    continue;
                };
                let group = groups.entry((app, when, kind)).or_default();
                if group.len() < 12_000 {
                    group.push((p, m.len()));
                } else {
                    stats.limited = true;
                }
            }
        }
    }
    if groups.len() > MAX_ROWS {
        stats.limited = true;
    }
    for ((app, when, kind), members) in groups.into_iter().rev().take(MAX_ROWS) {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let sample = members[0].0.clone();
        let bytes = members
            .iter()
            .fold(0u64, |total, (_, n)| total.saturating_add(*n));
        let count = members.len() as u64;
        if !emit(Event::Hit(Item {
            path: sample.clone(),
            sample,
            bytes,
            count,
            days: 0,
            kind: format!("{app} · {when} · {kind}"),
            advice: "仅统计，手动核对",
            review: Some(Review {
                inspection: Inspection::Attachments(members.into()),
                detail: format!(
                    "{count} 个文件，按所在月份或本地修改时间归类。仅可定位，不参与清理。"
                ),
                ..Default::default()
            }),
        })) {
            return false;
        }
    }
    true
}
