use super::*;
use anyhow::{ensure, Context};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    io::Read,
    path::Path,
};
use windows::{
    core::w,
    Win32::{
        System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER},
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FileOpenDialog, FileSaveDialog, IFileDialog,
            PathCreateFromUrlW, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
            FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
        },
    },
};

const MAX_HTML: usize = 8 * 1024 * 1024;
pub(super) fn menu_item() -> MenuItemSpec {
    entry(
        zsdesk_core::i18n::text("导入收藏…"),
        "import-html",
        true,
        false,
    )
}
pub(super) fn export_item() -> MenuItemSpec {
    entry(
        zsdesk_core::i18n::text("导出收藏…"),
        "export-html",
        true,
        false,
    )
}

fn choose(owner: HWND, save: bool) -> anyhow::Result<Option<PathBuf>> {
    let class = if save {
        &FileSaveDialog
    } else {
        &FileOpenDialog
    };
    let dialog: IFileDialog = unsafe { CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)? };
    unsafe {
        let flags = if save {
            FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST
        } else {
            FOS_FILEMUSTEXIST
        };
        dialog.SetOptions(dialog.GetOptions()? | flags | FOS_FORCEFILESYSTEM)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("HTML"),
            pszSpec: w!("*.html;*.htm"),
        }])?;
        dialog.SetDefaultExtension(w!("html"))?;
        if save {
            dialog.SetFileName(w!("ZSDesk-Bookmarks.html"))?;
        }
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error.into());
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let result = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        let path = PathBuf::from(result?);
        ensure!(
            !save
                || path.extension().and_then(|e| e.to_str()).is_some_and(|e| e
                    .eq_ignore_ascii_case("html")
                    || e.eq_ignore_ascii_case("htm")),
            "{}",
            zsdesk_core::i18n::text("请使用 .html 或 .htm 文件名")
        );
        Ok(Some(path))
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            _ => out.push(c),
        }
    }
    out
}

fn file_url(path: &Path) -> anyhow::Result<String> {
    let spelling = path
        .to_str()
        .context("收藏路径不是有效的 Unicode")?
        .replace('\\', "/");
    let mut url = String::from(if spelling.starts_with("//") {
        "file:"
    } else {
        "file:///"
    });
    for b in spelling.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            url.push(b as char);
        } else {
            write!(url, "%{b:02X}")?;
        }
    }
    Ok(url)
}

fn export(items: &[Bookmark]) -> anyhow::Result<String> {
    // Serialized Shell identifiers are machine-local. Export only an
    // equivalent parsing name and never rehydrate an imported raw PIDL.
    let sanitized;
    let items = if items
        .iter()
        .any(|b| matches!(b.target, ShellLocation::Shell { pidl: Some(_), .. }))
    {
        sanitized = items
            .iter()
            .cloned()
            .map(|mut b| {
                if let ShellLocation::Shell { pidl, .. } = &mut b.target {
                    *pidl = None;
                }
                b
            })
            .collect::<Vec<_>>();
        &sanitized[..]
    } else {
        items
    };
    crate::profile_sync::validate_bookmarks(items)?;
    let mut tree = HashMap::<Option<u64>, Vec<&Bookmark>>::new();
    for b in items {
        tree.entry(b.parent_id).or_default().push(b);
    }
    let mut out=String::from("<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n<TITLE>ZSDesk</TITLE>\n<H1>ZSDesk</H1>\n<DL><p>\n");
    fn emit(
        out: &mut String,
        tree: &HashMap<Option<u64>, Vec<&Bookmark>>,
        parent: Option<u64>,
    ) -> anyhow::Result<()> {
        for b in tree.get(&parent).into_iter().flatten() {
            let color = b.category_color.key();
            let name = escape(&b.display_name);
            if b.is_folder {
                writeln!(
                    out,
                    "<DT><H3 DATA-ZS-COLOR=\"{color}\" DATA-ZS-CLOSED=\"{}\">{name}</H3>\n<DL><p>",
                    u8::from(b.collapsed)
                )?;
                emit(out, tree, Some(b.id))?;
                out.push_str("</DL><p>\n");
            } else {
                let (url, extra) = if let ShellLocation::Path(p) = &b.target {
                    (
                        file_url(p)?,
                        format!(
                            " DATA-ZS-PATH=\"{}\"",
                            escape(p.to_str().context("收藏路径格式无效")?)
                        ),
                    )
                } else {
                    (
                        "#".to_owned(),
                        format!(
                            " DATA-ZS-TARGET=\"{}\"",
                            escape(&serde_json::to_string(&b.target)?)
                        ),
                    )
                };
                writeln!(
                    out,
                    "<DT><A HREF=\"{url}\" DATA-ZS-COLOR=\"{color}\"{extra}>{name}</A>"
                )?;
            }
            ensure!(out.len() <= MAX_HTML, "收藏文件超过 8 MiB");
        }
        Ok(())
    }
    emit(&mut out, &tree, None)?;
    out.push_str("</DL><p>\n");
    ensure!(out.len() <= MAX_HTML, "收藏文件超过 8 MiB");
    Ok(out)
}
fn entities(text: &str) -> String {
    let mut rest = text;
    let mut output = String::new();
    while let Some((prefix, suffix)) = rest.split_once('&') {
        output.push_str(prefix);
        rest = suffix;
        let Some(end) = suffix.as_bytes().iter().take(12).position(|&b| b == b';') else {
            output.push('&');
            continue;
        };
        let name = &suffix[..end];
        let value = match name {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            _ if name.starts_with("#x") || name.starts_with("#X") => {
                u32::from_str_radix(&name[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ => name
                .strip_prefix('#')
                .and_then(|n| n.parse().ok())
                .and_then(char::from_u32),
        };
        if let Some(ch) = value {
            output.push(ch);
            rest = &suffix[end + 1..];
        } else {
            output.push('&');
        }
    }
    output.push_str(rest);
    output
}

fn local_path(href: &str) -> Option<PathBuf> {
    let href = entities(href.trim());
    if href.contains('\0') {
        return None;
    }
    let path = if href
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        let input = wide(&href);
        let mut buf = vec![0u16; 32768];
        let mut count = buf.len() as u32;
        unsafe {
            PathCreateFromUrlW(
                PCWSTR(input.as_ptr()),
                PWSTR(buf.as_mut_ptr()),
                &mut count,
                0,
            )
        }
        .ok()?;
        let end = buf.iter().position(|c| *c == 0)?;
        PathBuf::from(String::from_utf16(&buf[..end]).ok()?)
    } else {
        PathBuf::from(href)
    };
    crate::profile_sync::validate_target(&ShellLocation::Path(path.clone()))
        .is_ok()
        .then_some(path)
}

fn attr<'a>(mut attrs: &'a str, wanted: &str) -> Option<&'a str> {
    while !attrs.trim_start().is_empty() {
        attrs = attrs.trim_start();
        let end = attrs
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .unwrap_or(attrs.len());
        let key = &attrs[..end];
        attrs = attrs[end..].trim_start();
        let Some(value) = attrs.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let (field, tail) =
            if let Some(quote) = value.chars().next().filter(|c| matches!(c, '\'' | '"')) {
                value[1..].split_once(quote)?
            } else {
                value.split_at(value.find(char::is_whitespace).unwrap_or(value.len()))
            };
        if key.eq_ignore_ascii_case(wanted) {
            return Some(field);
        }
        attrs = tail;
    }
    None
}

// Netscape bookmark exports use optional DT end tags. DL nesting defines the folder hierarchy.
fn import(session: &mut ExplorerSession, mut html: &str) -> anyhow::Result<usize> {
    let mut folders = HashMap::new();
    let mut links = HashSet::new();
    let key = |target: &ShellLocation| match target {
        ShellLocation::Path(p) => format!(
            "path:{}",
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_lowercase()
        ),
        ShellLocation::ThisPc => "pc".into(),
        ShellLocation::Shell { parsing_name, .. } => {
            format!("shell:{}", parsing_name.to_lowercase())
        }
        ShellLocation::Search { query, scope } => format!("query:{query:?}:{scope:?}"),
    };
    for bookmark in &session.bookmarks {
        if bookmark.is_folder {
            folders.insert(
                (bookmark.parent_id, bookmark.display_name.clone()),
                bookmark.id,
            );
        } else {
            links.insert((bookmark.parent_id, key(&bookmark.target)));
        }
    }
    let mut parents = vec![None];
    let mut category = None;
    let mut capture = None::<(bool, Option<ShellLocation>, String, BookmarkColor, bool)>;
    let mut added = 0usize;
    let mut entries = 0usize;
    while let Some((text, tag)) = html.split_once('<') {
        if let Some((_, _, title, _, _)) = &mut capture {
            title.push_str(text);
        }
        if let Some(comment) = tag.strip_prefix("!--") {
            html = comment.split_once("-->").context("HTML 注释未结束")?.1;
            continue;
        }
        let mut quoted = None;
        let end = tag
            .char_indices()
            .find_map(|(i, ch)| {
                if Some(ch) == quoted {
                    quoted = None;
                } else if quoted.is_none() {
                    if ch == '>' {
                        return Some(i);
                    }
                    if ch == '\'' || ch == '"' {
                        quoted = Some(ch);
                    }
                }
                None
            })
            .context("HTML 标签未结束")?;
        html = &tag[end + 1..];
        let tag = tag[..end].trim();
        let (name, attrs) = tag.split_at(tag.find(char::is_whitespace).unwrap_or(tag.len()));
        let parent = *parents.last().unwrap();
        let color = || {
            attr(attrs, "data-zs-color")
                .and_then(BookmarkColor::from_key)
                .unwrap_or_default()
        };
        match name.to_ascii_lowercase().as_str() {
            "h3" => {
                category = None;
                capture = Some((
                    true,
                    None,
                    String::new(),
                    color(),
                    attr(attrs, "data-zs-closed") == Some("1"),
                ));
            }
            "a" => {
                category = None;
                let target = if let Some(value) = attr(attrs, "data-zs-target") {
                    let t: ShellLocation = serde_json::from_str(&entities(value))?;
                    crate::profile_sync::validate_target(&t)?;
                    Some(t)
                } else {
                    attr(attrs, "data-zs-path")
                        .or_else(|| attr(attrs, "href"))
                        .and_then(local_path)
                        .map(ShellLocation::Path)
                };
                capture = Some((false, target, String::new(), color(), false));
            }
            "/h3" | "/a" => {
                let Some((folder, target, title, color, collapsed)) = capture.take() else {
                    continue;
                };
                entries += 1;
                ensure!(entries <= 20000, "收藏条目过多");
                let title = entities(title.trim());
                if folder && !title.is_empty() {
                    let id = *folders.entry((parent, title.clone())).or_insert_with(|| {
                        let id = session.take_id();
                        let mut b = Bookmark::folder(id, title, parent);
                        b.category_color = color;
                        b.collapsed = collapsed;
                        session.bookmarks.push(b);
                        added += 1;
                        id
                    });
                    category = Some(id);
                } else if let Some(target) = target {
                    if !links.insert((parent, key(&target))) {
                        continue;
                    }
                    let label = if title.is_empty() {
                        target.title()
                    } else {
                        title
                    };
                    let id = session.take_id();
                    let mut b = Bookmark::link(id, label, target, parent);
                    b.category_color = color;
                    session.bookmarks.push(b);
                    added += 1;
                }
            }
            "dl" => {
                ensure!(parents.len() < 128, "收藏分类层级过深");
                parents.push(category.take().or(parent));
            }
            "/dl" => {
                if parents.len() > 1 {
                    parents.pop();
                }
                category = None;
            }
            _ => {}
        }
    }
    ensure!(capture.is_none(), "HTML 收藏项未结束");
    Ok(added)
}

impl WindowState {
    pub(super) fn export_bookmarks(&mut self) {
        let result = (|| -> anyhow::Result<Option<usize>> {
            ensure!(
                self.picker.is_none(),
                "{}",
                zsdesk_core::i18n::text("请在文件管理窗口导出收藏")
            );
            let Some(dest) = choose(self.hwnd, true)? else {
                return Ok(None);
            };
            let text = export(&self.session.bookmarks)?;
            storage::write_atomic(&dest, text.as_bytes())?;
            Ok(Some(self.session.bookmarks.len()))
        })();
        match result {
            Ok(Some(n)) => self.show_message(zsdesk_core::tr_format!("已导出 {} 个收藏项", n)),
            Err(e) => self.show_message(e.to_string()),
            _ => {}
        }
    }
    pub(super) fn import_bookmarks(&mut self) {
        let result = (|| -> anyhow::Result<Option<usize>> {
            let Some(path) = choose(self.hwnd, false)? else {
                return Ok(None);
            };
            ensure!(
                self.picker.is_none(),
                "{}",
                zsdesk_core::i18n::text("请在文件管理窗口导入收藏")
            );
            let mut html = String::new();
            std::fs::File::open(Path::new(&path))?
                .take(8 * 1024 * 1024 + 1)
                .read_to_string(&mut html)?;
            ensure!(html.len() <= 8 * 1024 * 1024, "收藏文件超过 8 MiB");
            let mut draft = self.session.clone();
            let added = import(&mut draft, &html)?;
            if added != 0 {
                self.commit_bookmark_draft(draft)?;
            }
            Ok(Some(added))
        })();
        match result {
            Ok(Some(added)) => {
                self.show_message(zsdesk_core::tr_format!("已导入 {} 个收藏项", added))
            }
            Err(error) => self.show_message(error.to_string()),
            Ok(None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_import_keeps_nested_local_links_and_skips_duplicates() {
        let html = r#"<DL><DT><H3>设计</H3><DL><DT><A HREF="file:///C:/A%20B">A &amp; B</A>
            <DT><A href='\\server\share\方案'>共享</A><DT><A href='https://example.com'>网页</A></DL></DL>"#;
        let mut session = ExplorerSession::default();
        assert_eq!(import(&mut session, html).unwrap(), 3);
        let folder = session
            .bookmarks
            .iter()
            .find(|b| b.display_name == "设计")
            .unwrap()
            .id;
        let link = session
            .bookmarks
            .iter()
            .find(|b| b.display_name == "A & B")
            .unwrap();
        assert_eq!(
            (link.parent_id, link.target.as_path()),
            (Some(folder), Some(Path::new(r"C:\A B")))
        );
        assert_eq!(import(&mut session, html).unwrap(), 0);
    }
    #[test]
    fn roundtrip_keeps_colors_folders_special_paths_and_system_locations() {
        let mut folder = Bookmark::folder(20, "设计 & \"模型\" <A>".into(), None);
        folder.category_color = BookmarkColor::Teal;
        folder.collapsed = true;
        let src = vec![
            folder,
            Bookmark::folder(21, "空分类".into(), Some(20)),
            Bookmark::link(
                22,
                "样本".into(),
                ShellLocation::Path(PathBuf::from(r"C:\资料 #10\100% & 3D")),
                Some(20),
            ),
            Bookmark::link(
                23,
                "共享".into(),
                ShellLocation::Path(PathBuf::from(r"\\server\项目\方案")),
                Some(20),
            ),
            Bookmark::link(24, "此电脑".into(), ShellLocation::ThisPc, None),
        ];
        let html = export(&src).unwrap();
        assert!(
            html.contains("file:///C:/")
                && html.contains("%23")
                && html.contains("&lt;A&gt;")
                && html.contains("file://server/")
        );
        let mut dst = ExplorerSession::default();
        assert_eq!(import(&mut dst, &html).unwrap(), src.len());
        assert_eq!(import(&mut dst, &html).unwrap(), 0);
        assert_eq!(export(&dst.bookmarks).unwrap(), html);
        assert_eq!(dst.bookmarks[2].target, src[2].target);
    }
}
