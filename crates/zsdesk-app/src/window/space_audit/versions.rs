//! Version labels define groups, never eligibility. Only identical surplus copies
//! with a verified survivor can be recycled.
use super::*;
#[derive(Debug)]
pub(super) struct Entry {
    path: PathBuf,
    meta: fs::Metadata,
    tagged: bool,
    rank: Option<Vec<u32>>,
    pinned: bool,
}
type Groups = BTreeMap<(String, String, bool), Vec<Entry>>;
pub(super) fn pinned(p: &Path) -> bool {
    let n = name(p);
    [
        "原件",
        "原始",
        "原稿",
        "原版",
        "源文件",
        "归档",
        "最终",
        "终稿",
        "定稿",
        "批准",
        "盖章",
        "审定",
        "签发",
        "盖印",
        "签章",
        "签字",
        "已签",
        "送审",
        "报审",
        "交付",
        "提交",
        "发布",
        "正式",
        "留存",
        "备份",
        "保留",
        "授权",
        "证书",
        "凭证",
        "backup",
        "signed",
        "final",
        "original",
        "release",
    ]
    .iter()
    .any(|v| n.contains(v))
}
fn number(s: &str) -> Option<Vec<u32>> {
    let s = s
        .strip_prefix("版本")
        .or_else(|| s.strip_prefix("ver"))
        .or_else(|| s.strip_prefix('v'))
        .or_else(|| s.strip_prefix('第'))
        .unwrap_or(s);
    let s = s
        .strip_suffix("版")
        .or_else(|| s.strip_suffix("稿"))
        .unwrap_or(s);
    if s.is_empty() || s.len() > 22 || s.split('.').count() > 4 {
        return None;
    }
    s.split('.')
        .map(|part| {
            if part.is_empty() || part.len() > 5 || !part.bytes().all(|b| b.is_ascii_digit()) {
                None
            } else {
                part.parse().ok()
            }
        })
        .collect()
}
fn label(s: &str, bracket: bool, rules: &Rules) -> bool {
    if s.is_empty() || s.chars().count() > 32 {
        return false;
    }
    if rules
        .version_labels
        .iter()
        .any(|t| s == t.trim().to_lowercase())
    {
        return true;
    }
    if number(s).is_some() {
        return bracket || s.starts_with(['v', '第']) || s.ends_with(['版', '稿']);
    }
    let bare = s
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches(['-', '_', ' ']);
    if bracket && bare.ends_with('版') && bare.chars().count() > 1 {
        return true;
    }
    if bare.starts_with('第') && bare.ends_with(['稿', '版']) {
        return true;
    }
    [
        "修改",
        "修订",
        "修正",
        "修复",
        "优化",
        "初稿",
        "终稿",
        "定稿",
        "最终",
        "正式",
        "原始",
        "原件",
        "原稿",
        "原版",
        "备份",
        "副本",
        "拷贝",
        "新建",
        "更新",
        "精简",
        "精修",
        "校对",
        "补充",
        "调整",
        "美化",
        "排版",
        "对比",
        "可用",
        "清稿",
        "打印",
        "增加",
        "完善",
        "加强",
        "试用",
        "预览",
        "草稿",
        "送审",
        "报审",
        "提交",
        "交付",
        "重写",
        "生成",
        "修订稿",
        "改稿",
        "copy",
        "final",
        "draft",
        "fixed",
        "revised",
        "backup",
        "codex",
        "claude",
        "agent",
    ]
    .iter()
    .any(|x| {
        bare == *x || bare.strip_suffix('版') == Some(*x) || bare.strip_suffix('稿') == Some(*x)
    })
}
fn split(s: &str, rules: &Rules) -> Option<(&'static str, usize, String)> {
    for (left, right) in [('（', '）'), ('(', ')'), ('[', ']'), ('【', '】')] {
        if let Some(head) = s.strip_suffix(right) {
            if let Some(i) = head.rfind(left) {
                let marker = head[i + left.len_utf8()..].trim().to_lowercase();
                if label(&marker, true, rules) {
                    return Some(("bracket", i, marker));
                }
            }
        }
    }
    for (i, c) in s.char_indices().rev() {
        if matches!(c, '-' | '_' | ' ' | '—' | '·') {
            let marker = s[i + c.len_utf8()..].trim().to_lowercase();
            if label(&marker, false, rules) {
                return Some(("suffix", i, marker));
            }
        }
    }
    if let Some((i, _)) = s.char_indices().rev().find(|(_, c)| matches!(c, 'V' | 'v')) {
        let marker = s[i..].to_lowercase();
        if i > 0
            && number(&marker).is_some()
            && !s[..i].ends_with(|c: char| c.is_ascii_alphanumeric())
        {
            return Some(("version", i, marker));
        }
    }
    None
}
fn parse(stem: &str, rules: &Rules) -> (String, bool, Option<Vec<u32>>) {
    let mut base = stem.trim();
    let mut tagged = false;
    let mut rank = None;
    for _ in 0..5 {
        let Some((_, i, label)) = split(base, rules) else {
            break;
        };
        let shorter = base[..i].trim_end_matches([' ', '-', '_', '—', '·']);
        if shorter.is_empty() {
            break;
        }
        if rank.is_none() {
            rank = number(&label);
        }
        tagged = true;
        base = shorter;
    }
    (base.to_lowercase(), tagged, rank)
}
pub(super) fn family(p: &Path, dir: bool, rules: &Rules) -> Option<(String, String, bool)> {
    let file = p.file_name()?.to_str()?;
    if file.starts_with(['.', '~'])
        || file.contains('\u{fffd}')
        || file.chars().any(char::is_control)
    {
        return None;
    }
    let (stem, ext) = if dir {
        (file, String::new())
    } else {
        let ext = p.extension()?.to_str()?.to_lowercase();
        if matches!(
            ext.as_str(),
            "tmp"
                | "lock"
                | "part"
                | "crdownload"
                | "lnk"
                | "url"
                | "pdb"
                | "dll"
                | "obj"
                | "rlib"
                | "rmeta"
                | "sys"
                | "key"
                | "pfx"
                | "pem"
                | "cer"
        ) {
            return None;
        }
        (p.file_stem()?.to_str()?, ext)
    };
    let (base, _, _) = parse(stem, rules);
    Some((base, ext, dir))
}
pub(super) fn insert(groups: &mut Groups, p: PathBuf, m: fs::Metadata, rules: &Rules) {
    let Some(k) = family(&p, m.is_dir(), rules) else {
        return;
    };
    let stem = if m.is_dir() {
        p.file_name()
    } else {
        p.file_stem()
    }
    .unwrap()
    .to_string_lossy();
    let (_, tagged, rank) = parse(&stem, rules);
    let pin = pinned(&p) || !tagged;
    groups.entry(k).or_default().push(Entry {
        path: p,
        meta: m,
        tagged,
        rank,
        pinned: pin,
    });
}
fn order(rows: &mut [Entry]) {
    let numeric = rows.iter().filter(|x| x.tagged).all(|x| x.rank.is_some());
    rows.sort_by(|a, b| {
        let rank = if numeric {
            b.rank.cmp(&a.rank)
        } else {
            std::cmp::Ordering::Equal
        };
        rank.then_with(|| b.meta.modified().ok().cmp(&a.meta.modified().ok()))
            .then_with(|| a.path.cmp(&b.path))
    });
}
fn reserved(rows: &[Entry], index: usize, keep: usize) -> bool {
    rows[index].pinned || rows[..=index].iter().filter(|x| x.tagged).count() <= keep
}
pub(super) fn still_surplus(p: &Path, rules: &Rules, stop: &AtomicBool) -> Result<bool> {
    let wanted = family(p, false, rules).context("无法识别版本")?;
    let mut data = Groups::new();
    for (i, e) in fs::read_dir(p.parent().context("缺少上级目录")?)?.enumerate() {
        if i > 250_000 || stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let e = e?;
        let path = e.path();
        if family(&path, false, rules).as_ref() != Some(&wanted) || rules.blocked(&path) {
            continue;
        }
        let m = e.metadata()?;
        if regular(&m) && m.is_file() && m.len() > 0 && m.file_attributes() & 6 == 0 {
            insert(&mut data, path, m, rules);
        }
    }
    let Some(rows) = data.get_mut(&wanted) else {
        return Ok(false);
    };
    order(rows);
    Ok(rows
        .iter()
        .position(|x| x.path == p)
        .is_some_and(|i| !reserved(rows, i, rules.keep_versions)))
}
pub(super) fn groups(data: Groups, job: &mut Job<'_>) {
    let mut dir_budget = MAX_ENTRIES;
    for ((base, ext, is_dir), mut rows) in data {
        if job.stopped() || job.emitted >= MAX_ROWS {
            return;
        }
        if rows.len() < 2 || !rows.iter().any(|x| x.tagged) {
            continue;
        }
        if rows.len() > 512 || rows.len() + job.emitted > MAX_ROWS {
            job.stats.limited = true;
            continue;
        }
        order(&mut rows);
        job.group += 1;
        let id = job.group;
        let mut counts = BTreeMap::new();
        for e in &rows {
            *counts.entry(e.meta.len()).or_insert(0usize) += 1;
        }
        let mut digests = vec![None; rows.len()];
        let mut buf = vec![0u8; 128 * 1024];
        if !is_dir {
            for (i, e) in rows.iter().enumerate() {
                if job.stopped() {
                    return;
                }
                let len = e.meta.len();
                if counts[&len] < 2 {
                    continue;
                }
                if len > job.budget {
                    job.stats.limited = true;
                    continue;
                }
                job.budget -= len;
                digests[i] = files::digest(&e.path, len, job.stop, &mut buf);
            }
        }
        for (i, e) in rows.iter().enumerate() {
            if job.stopped() {
                return;
            }
            let protect = reserved(&rows, i, job.rules.keep_versions);
            let tag = if !e.tagged {
                "原文件，保留"
            } else if e.pinned {
                "重要版本，保留"
            } else if protect {
                "近期版本，保留"
            } else {
                "旧版有差异，保留"
            };
            let mut advice = tag;
            let mut other = None;
            let mut action = None;
            let mut why = if is_dir {
                tr("版本目录仅供核对，不做整目录清理")
            } else {
                tr("内容不同或没有相同大小的副本")
            };
            if !is_dir && counts[&e.meta.len()] > 1 && digests[i].is_none() {
                why = tr("无法完整读取或为硬链接，保留");
            }
            if let Some(hash) = digests[i] {
                if let Some((j, k)) = rows.iter().enumerate().find(|(j, _)| {
                    *j != i
                        && digests[*j] == Some(hash)
                        && reserved(&rows, *j, job.rules.keep_versions)
                }) {
                    other = Some(k.path.clone());
                    why = tr("与保留版本内容一致");
                    if !protect && !guarded(&e.path, job.rules) && !guarded(&k.path, job.rules) {
                        if let Ok((_, stamp)) = open_file(&e.path, false) {
                            if stamp.len == e.meta.len()
                                && Some(stamp.time) == e.meta.modified().ok()
                            {
                                action = Some(Action {
                                    path: e.path.clone(),
                                    stamp,
                                    proof: Proof::Version {
                                        keep: rows[j].path.clone(),
                                        hash,
                                        version: true,
                                    },
                                });
                                advice = "旧版重复，可回收";
                            }
                        }
                    } else if !protect {
                        advice = "保护目录，保留";
                    }
                } else if digests.iter().filter(|x| **x == Some(hash)).count() > 1 {
                    why = tr("相同内容只出现在旧稿中，整组保留");
                    if !protect {
                        advice = "旧稿独有，保留";
                    }
                }
            }
            if !protect
                && action.is_none()
                && advice == tag
                && counts[&e.meta.len()] > 1
                && digests[i].is_none()
            {
                advice = "未完整核对，保留";
            }
            let title = if is_dir {
                base.clone()
            } else {
                format!("{base}.{ext}")
            };
            let detail = format!(
                "{} {id:02} · {title}　{} {} / {}　{} {}　{}\r\n{}",
                tr("版本组"),
                tr("组内顺序"),
                i + 1,
                rows.len(),
                tr("保留代数"),
                job.rules.keep_versions,
                why,
                other
                    .as_ref()
                    .map(|v| format!("{}  {}", tr("保留文件"), v.display()))
                    .unwrap_or_else(|| e.path.display().to_string())
            );
            let review = Review {
                detail,
                other,
                action,
                ..Default::default()
            };
            let kind = format!("{} {id:02}", tr(if is_dir { "版本目录" } else { "版本组" }));
            let item = if is_dir {
                let c = Candidate {
                    path: e.path.clone(),
                    kind,
                    advice: if protect {
                        "保留目录"
                    } else {
                        "旧目录，仅核对"
                    },
                    marker: None,
                };
                let Some(mut x) = measure(&c, job.rules, job.stop, &mut dir_budget) else {
                    job.stats.skipped += 1;
                    continue;
                };
                x.review = Some(review);
                x.sample = x.path.clone();
                x
            } else {
                row(e.path.clone(), &e.meta, kind, advice, 1, review)
            };
            if !job.push(item) {
                return;
            }
        }
    }
}
