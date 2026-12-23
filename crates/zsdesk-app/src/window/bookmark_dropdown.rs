//! Browser-style bookmarks use one menu for every visible category. Navigation
//! between pages does not end the menu loop, release capture or create a window.
use super::*;
use crate::flyout_menu::MenuAnchor;
use std::{
    cell::OnceCell,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc,
    },
};
use zsdesk_core::i18n::text as tr;
use zsdesk_windows::flyout::{
    self, BookmarkDropdown, BookmarkPage, BookmarkPages, FlyoutItem, Glyph,
};
#[derive(Default)]
struct Page {
    source: Option<usize>,
    children: Vec<u32>,
    back: Option<usize>,
    initial: OnceCell<Box<BookmarkPage>>,
    ready: OnceCell<Box<BookmarkPage>>,
    loading: RefCell<Option<mpsc::Receiver<Vec<PathBuf>>>>,
}
struct Pages<'a> {
    source: &'a [Bookmark],
    rows: Vec<Page>,
    indices: HashMap<u64, usize>,
    actions: RefCell<Vec<Choice>>,
    cancelled: Arc<AtomicBool>,
}
enum Choice {
    Command(String),
    Path(PathBuf),
}
impl Drop for Pages<'_> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

fn command(id: usize, label: &str, glyph: Option<Glyph>) -> FlyoutItem {
    FlyoutItem::Command {
        id,
        label: label.replace('&', "&&"),
        enabled: true,
        checked: false,
        glyph,
    }
}
fn note(label: &str) -> FlyoutItem {
    FlyoutItem::Command {
        id: usize::MAX,
        label: tr(label).into(),
        enabled: false,
        checked: false,
        glyph: None,
    }
}
fn icon(code: &'static str) -> Option<Glyph> {
    Some(Glyph::Fluent {
        code,
        accent: false,
    })
}

const MAX_CHILDREN: usize = 80;
static READERS: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        READERS.fetch_sub(1, Ordering::Release);
    }
}

fn subfolders(dir: &std::path::Path, stop: &AtomicBool) -> Vec<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    let mut result = Vec::new();
    // Do not contact UNC servers, resolve junctions or hydrate cloud files when hovering.
    let Some(std::path::Component::Prefix(prefix)) = dir.components().next() else {
        return result;
    };
    let std::path::Prefix::Disk(drive) = prefix.kind() else {
        return result;
    };
    let root = [drive as u16, 58, 92, 0];
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(path: *const u16) -> u32;
    }
    if !dir.is_absolute() || unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
        return result;
    }
    const SKIP: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;
    for part in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if stop.load(Ordering::Acquire)
            || !std::fs::symlink_metadata(part)
                .is_ok_and(|m| m.is_dir() && m.file_attributes() & SKIP == 0)
        {
            return result;
        }
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return result;
    };
    for entry in entries.take(4096).flatten() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if entry
            .metadata()
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & (SKIP | 0x2 | 0x4) == 0)
        {
            result.push(entry.path());
            if result.len() > MAX_CHILDREN {
                break;
            }
        }
    }
    result.sort_by_cached_key(|p| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    });
    result
}

impl<'a> Pages<'a> {
    fn new(bookmarks: &'a [Bookmark], visible: usize) -> Self {
        let mut rows = vec![Page::default()];
        let mut indices = HashMap::new();
        let mut top = 0;
        for (i, b) in bookmarks.iter().enumerate() {
            let exposed = b.parent_id.is_none() && top < visible;
            if b.parent_id.is_none() {
                top += 1;
            }
            if b.is_folder || (exposed && b.target.as_path().is_some()) {
                indices.insert(b.id, rows.len());
                rows.push(Page {
                    source: Some(i),
                    ..Default::default()
                });
            }
        }
        let mut top = 0;
        for (i, b) in bookmarks.iter().enumerate() {
            let exposed = b.parent_id.is_none() && top < visible;
            if b.parent_id.is_none() {
                top += 1;
            }
            if exposed {
                continue;
            }
            let parent = b
                .parent_id
                .and_then(|id| indices.get(&id).copied())
                .unwrap_or(0);
            rows[parent].children.push(i as u32);
            if let Some(&n) = indices.get(&b.id) {
                rows[n].back = Some(parent);
            }
        }
        Self {
            source: bookmarks,
            indices,
            rows,
            actions: Default::default(),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
    fn action(&self, value: Choice) -> usize {
        let mut actions = self.actions.borrow_mut();
        let index = self.rows.len() + actions.len();
        actions.push(value);
        index
    }
    fn cmd(&self, key: String) -> usize {
        self.action(Choice::Command(key))
    }
    fn take_choice(&self, id: usize) -> Option<Choice> {
        let i = id.checked_sub(self.rows.len())?;
        let mut actions = self.actions.borrow_mut();
        if i >= actions.len() {
            return None;
        }
        Some(actions.swap_remove(i))
    }
    fn directory_page(&self, b: &Bookmark, children: Option<Vec<PathBuf>>) -> BookmarkPage {
        let mut page = BookmarkPage::default();
        page.items.push(command(
            self.cmd(format!("link-{}", b.id)),
            &b.display_name,
            Some(Glyph::Bookmark(b.category_color)),
        ));
        page.edit.push(Some(self.cmd(format!("edit-{}", b.id))));
        page.items.push(FlyoutItem::Separator);
        match children {
            None => page.items.push(note("正在读取子文件夹…")),
            Some(paths) if paths.is_empty() => page.items.push(note("没有可显示的子文件夹")),
            Some(paths) => {
                let more = paths.len() > MAX_CHILDREN;
                for path in paths.into_iter().take(MAX_CHILDREN) {
                    let label = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    page.items.push(command(
                        self.action(Choice::Path(path)),
                        &label,
                        icon(zsdesk_ui::theme::glyph::FOLDER),
                    ));
                }
                if more {
                    page.items.push(command(
                        self.cmd(format!("link-{}", b.id)),
                        tr("打开文件夹查看更多"),
                        icon("\u{E8A7}"),
                    ));
                }
            }
        }
        page
    }
    fn load(&self, row: &Page) -> BookmarkPage {
        let source = row.source.map(|i| &self.source[i]);
        if let Some(b) = source.filter(|b| !b.is_folder) {
            if let Some(path) = b.target.as_path() {
                if READERS
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                        (n < 3).then_some(n + 1)
                    })
                    .is_ok()
                {
                    let permit = Permit;
                    let (tx, rx) = mpsc::sync_channel(1);
                    let dir = path.to_owned();
                    let stop = self.cancelled.clone();
                    if std::thread::Builder::new()
                        .name("zsdesk-bookmark-children".into())
                        .spawn(move || {
                            let _permit = permit;
                            let _ = tx.send(subfolders(&dir, &stop));
                        })
                        .is_ok()
                    {
                        *row.loading.borrow_mut() = Some(rx);
                        return self.directory_page(b, None);
                    }
                }
            }
            return self.directory_page(b, Some(Vec::new()));
        }
        let mut page = BookmarkPage {
            back: row.back,
            ..Default::default()
        };
        if let (Some(back), Some(b)) = (row.back, source) {
            page.items.push(command(
                back,
                &format!("{}  ·  {}", tr("返回上一级"), b.display_name),
                icon("\u{E72B}"),
            ));
            page.items.push(FlyoutItem::Separator);
            page.edit.extend([None, None]);
        }
        for &i in &row.children {
            let b = &self.source[i as usize];
            let child = if b.is_folder {
                command(
                    self.indices[&b.id],
                    &b.display_name,
                    Some(Glyph::Bookmark(b.category_color)),
                )
            } else {
                command(
                    self.cmd(format!("link-{}", b.id)),
                    &b.display_name,
                    icon(zsdesk_ui::theme::glyph::FOLDER),
                )
            };
            page.items.push(child);
            page.edit.push(Some(self.cmd(format!("edit-{}", b.id))));
        }
        if row.children.is_empty() {
            page.items.push(note("此分类为空"));
        }
        page.items.push(FlyoutItem::Separator);
        if let Some(b) = source {
            page.items.push(command(
                self.cmd(format!("add-{}", b.id)),
                tr("收藏当前文件夹到此分类"),
                icon("\u{E710}"),
            ));
            page.items.push(command(
                self.cmd(format!("edit-{}", b.id)),
                tr("管理此分类"),
                icon("\u{E70F}"),
            ));
        } else {
            for (id, label, glyph) in [
                ("add", "收藏当前文件夹", "\u{E710}"),
                ("new-folder", "新建分类目录", "\u{E8F4}"),
                ("manage", "管理收藏项", "\u{E70F}"),
                ("save-tabs", "将所有标签页保存为新分类", "\u{E74E}"),
                ("import-html", "导入收藏…", "\u{E8B5}"),
                ("export-html", "导出收藏…", "\u{E74E}"),
            ] {
                page.items
                    .push(command(self.cmd(id.into()), tr(label), icon(glyph)));
            }
        }
        page
    }
}
impl BookmarkPages for Pages<'_> {
    fn get(&self, index: usize) -> Option<&BookmarkPage> {
        let page = self.rows.get(index)?;
        Some(
            page.ready
                .get()
                .unwrap_or_else(|| page.initial.get_or_init(|| Box::new(self.load(page)))),
        )
    }
    fn poll(&self, index: usize) -> bool {
        let Some(page) = self.rows.get(index) else {
            return false;
        };
        let Some(source) = page.source else {
            return false;
        };
        let mut channel = page.loading.borrow_mut();
        let Some(rx) = channel.as_ref() else {
            return false;
        };
        let children = match rx.try_recv() {
            Ok(paths) => paths,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Vec::new(),
        };
        channel.take();
        page.ready
            .set(Box::new(self.directory_page(&self.source[source], Some(children))))
            .is_ok()
    }
}


impl WindowState {
    fn highlight_bookmark(&mut self, hit: Hit) {
        self.hover = hit;
        let r = self.row_of_bookmarks();
        if r.is_empty() {
            return;
        }
        unsafe {
            use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
            let dc = GetDC(Some(self.hwnd));
            if !dc.is_invalid() {
                self.paint_update(
                    dc,
                    RECT {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                );
                ReleaseDC(Some(self.hwnd), dc);
            }
        }
    }
    pub(in crate::window) fn track_bookmark_dropdown(
        &mut self,
        root: Option<u64>,
        anchor: LayoutRect,
    ) -> Option<String> {
        // Temporarily borrow the last saved snapshot so repainting the live
        // toolbar can mutate its graphics cache without copying every bookmark.
        let saved = std::mem::take(&mut self.bookmarks_saved);
        let choice = if saved == self.session.bookmarks {
            self.track_pages(&saved, root, anchor)
        } else {
            self.track_pages(&self.session.bookmarks.clone(), root, anchor)
        };
        self.bookmarks_saved = saved;
        match choice? {
            Choice::Command(key) => Some(key),
            Choice::Path(path) => {
                unsafe {
                    self.open_folder(ShellLocation::Path(path), FolderSource::Bookmarks);
                }
                None
            }
        }
    }
    fn track_pages(
        &mut self,
        items: &[Bookmark],
        root: Option<u64>,
        anchor: LayoutRect,
    ) -> Option<Choice> {
        let visible = self.layout.bookmarks.len();
        let menu = Pages::new(items, visible);
        let start = match root {
            Some(id) => *menu.indices.get(&id)?,
            None => 0,
        };
        let mut zones = Vec::new();
        let mut hits = HashMap::new();
        let vertical = self.layout.bookmarks_vertical;
        let bar = self.layout.bookmarks_row;
        if visible > 0 {
            for (slot, &rect) in self.layout.bookmarks.iter().enumerate() {
                let Some(page) = self
                    .bookmark_index(slot)
                    .and_then(|i| menu.indices.get(&self.session.bookmarks[i].id))
                    .copied()
                else {
                    continue;
                };
                if rect.is_empty() {
                    continue;
                }
                let mut zone = rect;
                if !vertical {
                    zone.y = bar.y;
                    zone.height = bar.height;
                }
                if let Some(next) = self.layout.bookmarks.get(slot + 1) {
                    if vertical {
                        zone.height = next.y - zone.y;
                    } else {
                        zone.width = next.x - zone.x;
                    }
                }
                if let MenuAnchor::Below(bounds) = input::screen_anchor(self.hwnd, Some(zone)) {
                    zones.push((bounds, page));
                }
                hits.insert(page, Hit::Bookmark(slot));
            }
            if !self.layout.bookmark_overflow.is_empty() {
                if let MenuAnchor::Below(bounds) =
                    input::screen_anchor(self.hwnd, Some(self.layout.bookmark_overflow))
                {
                    zones.push((bounds, 0));
                }
                hits.insert(0, Hit::BookmarkOverflow);
            }
        }
        let placement = zones
            .iter()
            .find(|(_, n)| *n == start)
            .map(|(r, _)| MenuAnchor::Below(*r))
            .unwrap_or_else(|| input::screen_anchor(self.hwnd, Some(anchor)));
        let owner = self.hwnd;
        let mut switched = |page| {
            if let Some(&hit) = hits.get(&page) {
                self.highlight_bookmark(hit);
            }
        };
        switched(start);
        let choice = flyout::track_bookmarks(
            owner,
            placement,
            zsdesk_windows::theme::menus_dark(),
            BookmarkDropdown {
                pages: &menu,
                zones: &zones,
                start,
                on_switch: &mut switched,
            },
        );
        self.hover = Hit::None;
        self.invalidate_rect(self.row_of_bookmarks());
        menu.take_choice(choice?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Isolated process, synthetic bookmarks only, no physical folder access"]
    fn bookmark_menu_memory_fixture() {
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            size: u32,
            faults: u32,
            values: [usize; 9],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn K32GetProcessMemoryInfo(
                process: windows::Win32::Foundation::HANDLE,
                counters: *mut Counters,
                size: u32,
            ) -> i32;
        }
        fn private_bytes() -> usize {
            let mut data = Counters {
                size: std::mem::size_of::<Counters>() as u32,
                ..Default::default()
            };
            let size = data.size;
            assert_ne!(
                unsafe {
                    K32GetProcessMemoryInfo(
                        windows::Win32::System::Threading::GetCurrentProcess(),
                        &mut data,
                        size,
                    )
                },
                0
            );
            data.values[8]
        }
        let mut bookmarks = Vec::new();
        for category in 1..=200u64 {
            bookmarks.push(Bookmark::folder(category, format!("项目 {category}"), None));
            for i in 0..50u64 {
                bookmarks.push(Bookmark::link(
                    category * 1000 + i,
                    format!("材质分类 {i}"),
                    ShellLocation::ThisPc,
                    Some(category),
                ));
            }
        }
        let before = private_bytes();
        let start = std::time::Instant::now();
        let menu = Pages::new(&bookmarks, 10);
        let first = menu.indices[&1];
        assert!(std::hint::black_box(&menu.get(first).unwrap().items).len() >= 50);
        println!(
            "bookmark menu 10200 rows: extra_private={} bytes elapsed_us={}",
            private_bytes().saturating_sub(before),
            start.elapsed().as_micros()
        );
        std::hint::black_box(menu);
    }
    #[test]
    fn a_folder_link_beside_one_category_loads_only_its_direct_children() {
        let root =
            std::env::temp_dir().join(format!("zsdesk-bookmarked-folder-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let child = root.join("材质和贴图");
        std::fs::create_dir(&child).unwrap();
        std::fs::create_dir(child.join("嵌套")).unwrap();
        std::fs::write(root.join("说明.txt"), b"fixture").unwrap();
        let mut entries = vec![Bookmark::folder(1, "项目".into(), None)];
        for id in 2..=7 {
            entries.push(Bookmark::link(
                id,
                format!("目录 {id}"),
                ShellLocation::Path(root.clone()),
                None,
            ));
        }
        let menu = Pages::new(&entries, 7);
        assert_eq!(menu.indices.len(), 7);
        let index = menu.indices[&4];
        let loading = menu.get(index).unwrap();
        assert_eq!(loading.items.len(), 3);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !menu.poll(index) {
            assert!(
                std::time::Instant::now() < deadline,
                "subfolders did not arrive"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let page = menu.get(index).unwrap();
        assert_eq!(page.items.len(), 3);
        let FlyoutItem::Command { id, .. } = page.items[2] else {
            panic!("subfolder missing")
        };
        assert!(matches!(menu.take_choice(id),Some(Choice::Path(path)) if path==child));
        assert_eq!(
            menu.rows
                .iter()
                .filter(|r| r.initial.get().is_some())
                .count(),
            1
        );
        std::fs::remove_file(root.join("说明.txt")).unwrap();
        std::fs::remove_dir(child.join("嵌套")).unwrap();
        std::fs::remove_dir(child).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn bookmark_navigation_is_flat_and_keeps_the_overflow_parent() {
        let mut folder = Bookmark::folder(8, "模型".into(), Some(7));
        folder.category_color = BookmarkColor::Green;
        let entries = [
            Bookmark::folder(7, "项目".into(), None),
            folder,
            Bookmark::link(9, "材质 & 灯光".into(), ShellLocation::ThisPc, Some(8)),
            Bookmark::folder(10, "更多".into(), None),
        ];
        let menu = Pages::new(&entries, 1);
        let root = menu.indices[&7];
        let child = menu.indices[&8];
        assert_eq!(menu.get(root).unwrap().back, None);
        assert!(menu.rows[child].initial.get().is_none());
        assert_eq!(menu.get(child).unwrap().back, Some(root));
        assert_eq!(menu.get(menu.indices[&10]).unwrap().back, Some(0));
        assert!(menu
            .rows
            .iter()
            .filter_map(|p| p.initial.get())
            .flat_map(|p| &p.items)
            .all(|i| !matches!(i, FlyoutItem::Submenu { .. })));
        assert!(
            matches!(&menu.get(root).unwrap().items[0],FlyoutItem::Command{id,glyph:Some(Glyph::Bookmark(BookmarkColor::Green)),..} if *id==child)
        );
        let FlyoutItem::Command { id, .. } = &menu.get(child).unwrap().items[2] else {
            panic!()
        };
        let actions = menu.actions.borrow();
        assert!(matches!(&actions[*id-menu.rows.len()],Choice::Command(key) if key=="link-9"));
        assert!(
            matches!(&actions[menu.get(child).unwrap().edit[2].unwrap()-menu.rows.len()],Choice::Command(key) if key=="edit-9")
        );
    }
}
