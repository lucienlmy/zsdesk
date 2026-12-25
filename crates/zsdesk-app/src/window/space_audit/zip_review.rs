//! Read ZIP entries in memory, never extract them. Every match must use one
//! consistent root and an exact relative path. Fail closed on ambiguity.
use super::*;
use std::io::{BufReader, Seek, SeekFrom};
use windows::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
use zip::ZipArchive;
const MAX_MEMBERS: usize = 10_000;
const MAX_UNPACKED: u64 = 4 * GIB;
fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}
fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
}
// A bounded standard central directory also catches repeated names that
// an indexed ZIP reader may otherwise merge. ZIP64 and split files stay put.
fn directory(mut f: &fs::File) -> Result<(usize, u64)> {
    let len = f.metadata()?.len();
    ensure!((22..=4 * GIB - 1).contains(&len), "不支持此 ZIP 大小");
    let tail = len.min(65557);
    f.seek(SeekFrom::End(-(tail as i64)))?;
    let mut buf = vec![0; tail as usize];
    f.read_exact(&mut buf)?;
    let end = (0..=buf.len() - 22)
        .rev()
        .find(|&i| &buf[i..i + 4] == b"PK\x05\x06" && i + 22 + u16_at(&buf, i + 20) == buf.len())
        .context("ZIP 目录缺失或已损坏")?;
    let count = u16_at(&buf, end + 10);
    let size = u32_at(&buf, end + 12);
    let offset = u32_at(&buf, end + 16);
    ensure!(
        u32_at(&buf, end + 4) == 0
            && count == u16_at(&buf, end + 8)
            && (1..=MAX_MEMBERS).contains(&count)
            && size <= 16 * 1024 * 1024
            && offset as u64 + size as u64 == len - tail + end as u64,
        "分卷、ZIP64、空包或目录超限"
    );
    f.seek(SeekFrom::Start(0))?;
    Ok((count, offset as u64))
}
fn member_name(raw: &[u8], decoded: &str) -> Result<String> {
    if let Ok(s) = std::str::from_utf8(raw) {
        return Ok(s.to_owned());
    }
    // Legacy Windows archives often store Chinese names without a UTF-8 flag.
    let mut out = vec![0u16; raw.len()];
    let n = unsafe { MultiByteToWideChar(936, MB_ERR_INVALID_CHARS, raw, Some(&mut out)) };
    if n > 0 {
        return Ok(String::from_utf16(&out[..n as usize])?);
    }
    ensure!(decoded.is_ascii(), "无法可靠识别成员名编码");
    Ok(decoded.to_owned())
}
struct Member {
    index: usize,
    relative: PathBuf,
    bytes: u64,
    dir: bool,
}
#[derive(Default)]
pub(super) struct Check {
    count: u64,
    same: u64,
    changed: u64,
    missing: u64,
    unknown: u64,
    folder: PathBuf,
    sample: Option<PathBuf>,
    notes: Vec<String>,
    variants: usize,
    bytes: u64,
}
impl Check {
    pub(super) fn exact(&self) -> bool {
        self.same == self.count
            && self.count > 0
            && self.bytes > 0
            && self.missing + self.unknown + self.changed == 0
    }
    fn note(&mut self, what: &str, rel: &Path) {
        if self.notes.len() < 12 {
            self.notes.push(format!("{}  {}", tr(what), rel.display()));
        }
    }
    fn score(&self) -> (bool, u64, u64, std::cmp::Reverse<u64>) {
        (
            self.exact(),
            self.same,
            self.changed,
            std::cmp::Reverse(self.missing + self.unknown),
        )
    }
}
fn exists(root: &Path, rel: &Path, rules: &Rules) -> Result<Option<fs::Metadata>> {
    let mut path = root.to_owned();
    for c in rel.components() {
        ensure!(matches!(c, Component::Normal(_)), "成员路径无效");
        path.push(c);
        ensure!(!rules.blocked(&path), "已排除");
        let m = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            regular(&m) && m.file_attributes() & 6 == 0,
            "已跳过链接或系统文件"
        );
        if m.is_dir() {
            ensure!(!held(&path) && !project(&path), "受保护目录");
        }
    }
    Ok(Some(fs::symlink_metadata(path)?))
}
pub(super) fn compare(
    path: &Path,
    input: &fs::File,
    rules: &Rules,
    stop: &AtomicBool,
    budget: &mut u64,
) -> Result<Check> {
    let (count, offset) = directory(input)?;
    let mut z = ZipArchive::new(BufReader::new(input))?;
    ensure!(
        z.len() == count && z.offset() == 0 && z.central_directory_start() == offset,
        "ZIP 条目有重名或结构异常"
    );
    let mut members = Vec::with_capacity(count);
    let mut keys = HashSet::new();
    let mut total = 0u64;
    for i in 0..count {
        ensure!(!stop.load(Ordering::Relaxed), "已停止");
        let f = z.by_index_raw(i)?;
        ensure!(
            !f.encrypted() && !f.is_symlink() && f.name_raw().len() <= 2048,
            "加密条目、链接或过长的名称"
        );
        ensure!(
            matches!(
                f.compression(),
                zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
            ),
            "不支持此压缩方法"
        );
        let member = member_name(f.name_raw(), f.name())?;
        ensure!(
            !member.split(['\\', '/']).any(|s| s == ".." || s == ".") && !member.contains('\0'),
            "压缩包包含异常路径"
        );
        let relative = zsdesk_windows::archive::member_path(&member)?;
        ensure!(
            !relative.as_os_str().is_empty()
                && keys.insert(key(&relative))
                && relative.components().count() <= 80,
            "存在重名、过深或空路径"
        );
        let dir = f.is_dir();
        ensure!(!dir || f.size() == 0, "目录条目包含数据");
        ensure!(
            f.size() <= MAX_UNPACKED
                && f.size()
                    <= f.compressed_size()
                        .saturating_mul(1000)
                        .saturating_add(16 * 1024 * 1024),
            "单项解压预算超限"
        );
        total = total.checked_add(f.size()).context("容量超限")?;
        ensure!(total <= MAX_UNPACKED, "超过 4 GiB 解压校验上限");
        members.push(Member {
            index: i,
            relative,
            bytes: f.size(),
            dir,
        });
    }
    let n = members.iter().filter(|x| !x.dir).count() as u64;
    ensure!(n > 0 && total > 0, "没有可核对的非空文件");
    let parent = path.parent().context("无法定位压缩包")?;
    let stem = path.file_stem().context("缺少 ZIP 文件名")?;
    let named = parent.join(stem);
    let mut roots = Vec::new();
    if named != path && allowed(&named, rules) && !project(&named) {
        roots.push((named.clone(), false));
        let common = members[0].relative.components().next();
        if members.iter().all(|m| {
            m.relative.components().next() == common
                && (m.dir || m.relative.components().count() >= 2)
        }) {
            roots.push((named, true));
        }
    }
    roots.push((parent.to_owned(), false));
    let mut hashes = BTreeMap::new();
    let mut best = None;
    for (base, strip) in roots {
        let mut check = Check {
            folder: base.clone(),
            count: n,
            bytes: total,
            ..Default::default()
        };
        let mut seen_variants = HashSet::new();
        for m in &members {
            ensure!(!stop.load(Ordering::Relaxed), "已停止");
            let relative = if strip {
                m.relative.components().skip(1).collect::<PathBuf>()
            } else {
                m.relative.clone()
            };
            if relative.as_os_str().is_empty() && m.dir {
                continue;
            }
            let local = base.join(&relative);
            if key(&local) == key(path) {
                check.unknown += 1;
                check.note("与压缩包自身重名", &relative);
                continue;
            }
            let meta = match exists(&base, &relative, rules) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    check.missing += 1;
                    check.note("缺少", &relative);
                    continue;
                }
                Err(_) => {
                    check.unknown += 1;
                    check.note("无法核对", &relative);
                    continue;
                }
            };
            if m.dir {
                if !meta.is_dir() {
                    check.unknown += 1;
                    check.note("目录冲突", &relative);
                }
                continue;
            }
            if !meta.is_file() {
                check.unknown += 1;
                check.note("文件类型不符", &relative);
                continue;
            }
            if check.sample.is_none() {
                check.sample = Some(local.clone());
            }
            if m.bytes != meta.len() {
                check.changed += 1;
                check.note("大小不同", &relative);
                continue;
            }
            let expected = if let Some(hash) = hashes.get(&m.index) {
                *hash
            } else {
                let mut member = z.by_index(m.index)?;
                let hash = fingerprint(&mut member, m.bytes, stop, budget)?;
                hashes.insert(m.index, hash);
                hash
            };
            let Ok((mut file, stamp)) = open_file(&local, false) else {
                check.unknown += 1;
                check.note("被占用或有硬链接", &relative);
                continue;
            };
            if stamp.len != m.bytes || fingerprint(&mut file, stamp.len, stop, budget)? != expected
            {
                check.changed += 1;
                check.note("内容不同", &relative);
                continue;
            }
            check.same += 1;
            if let Some(folder) = local.parent() {
                if seen_variants.len() < 64 && seen_variants.insert(key(folder)) {
                    if let Ok(items) = fs::read_dir(folder) {
                        let wanted = versions::family(&local, false, rules);
                        for e in items.take(512).flatten() {
                            if stop.load(Ordering::Relaxed) {
                                anyhow::bail!("已停止");
                            }
                            let sibling = e.path();
                            if sibling != local
                                && sibling != path
                                && wanted.is_some()
                                && versions::family(&sibling, false, rules) == wanted
                                && e.metadata()
                                    .is_ok_and(|m| regular(&m) && m.is_file() && m.len() > 0)
                                && !rules.blocked(&sibling)
                            {
                                check.variants += 1;
                                check.note("另有版本，原样保留", Path::new(&e.file_name()));
                            }
                        }
                    }
                }
            }
        }
        if best
            .as_ref()
            .is_none_or(|old: &Check| old.score() < check.score())
        {
            best = Some(check);
        }
        if best.as_ref().is_some_and(|c| c.exact()) {
            break;
        }
    }
    best.context("没有可比对的位置")
}
pub(super) fn inspect(
    p: &Path,
    m: &fs::Metadata,
    rules: &Rules,
    stop: &AtomicBool,
    budget: &mut u64,
) -> Item {
    let checked = (|| -> Result<_> {
        let (input, stamp) = open_file(p, false)?;
        let check = compare(p, &input, rules, stop, budget)?;
        Ok((stamp, check))
    })();
    let (stamp, check) = match checked {
        Ok(v) => v,
        Err(e) => {
            return row(
                p.to_owned(),
                m,
                tr("ZIP 未核验").to_owned(),
                "保留，无法核对",
                1,
                Review {
                    detail: format!("{}  {}\r\n{e:#}", tr("未完成对照"), p.display()),
                    ..Default::default()
                },
            );
        }
    };
    let protected = guarded(p, rules)
        || versions::pinned(p)
        || check.sample.as_ref().is_some_and(|x| guarded(x, rules));
    let (kind, advice) = if check.exact() {
        (
            if check.variants > 0 {
                "原件及其他版本"
            } else {
                "ZIP 内容一致"
            },
            if protected {
                "保护项，保留"
            } else {
                "已完整解压，可回收"
            },
        )
    } else if check.unknown > 0 {
        ("ZIP 未完整核验", "保留，无法核对")
    } else if check.changed > 0 && check.missing > 0 {
        ("有修改且有缺失", "保留压缩包")
    } else if check.changed > 0 {
        ("解压后有修改", "保留压缩包")
    } else if check.same == 0 {
        ("未找到解压副本", "保留压缩包")
    } else {
        ("解压不完整", "保留压缩包")
    };
    let action = if check.exact() && !protected {
        Some(Action {
            path: p.to_owned(),
            stamp,
            proof: Proof::Zip,
        })
    } else {
        None
    };
    let detail = format!(
        "{}  {}\r\n{} {}    {} {}    {} {}    {} {}    {} {}\r\n{}",
        tr("对照目录"),
        check.folder.display(),
        tr("归档文件"),
        check.count,
        tr("相同"),
        check.same,
        tr("修改"),
        check.changed,
        tr("缺少"),
        check.missing,
        tr("未确认"),
        check.unknown,
        check.notes.join("\r\n")
    );
    row(
        p.to_owned(),
        m,
        tr(kind).into(),
        advice,
        1,
        Review {
            detail,
            other: check.sample,
            action,
            ..Default::default()
        },
    )
}
