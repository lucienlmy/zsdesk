//! The first page owns the selections. The list view is only a projection of
//! one category. Held files and operation failures never acquire actions.
use super::*;
use std::collections::{BTreeMap, HashSet};
pub(super) const LIST: usize = 1600;
pub(super) const SAVE: usize = 1642;
pub(super) const TAB_ALL: usize = 1650;
pub(super) const TAB_AUTO: usize = 1651;
pub(super) const TAB_MANUAL: usize = 1652;
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    All,
    Recommended,
    Cautious,
}
impl Scope {
    fn includes(self, k: Category) -> bool {
        k.selectable()
            && match self {
                Self::All => true,
                Self::Recommended => k.automatic(),
                Self::Cautious => !k.automatic(),
            }
    }
}
pub(super) const FINISH: usize = 1640;
pub(super) const BIN: usize = 1641;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Off,
    Select,
    Inspect,
    Files(usize),
    Working,
    Done,
    Issues,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Category {
    Temp,
    Web,
    Manual,
    Rust,
    JetBrains,
    Packages,
    Zip,
    Copies,
    Attachments,
    CadRecovery,
    Windows,
    Development,
    Programs,
    System,
    Archives,
    Documents,
    Other,
}
impl Category {
    fn classify(x: &Item) -> Self {
        let k = &x.kind;
        match x.review.as_ref().map(|r| &r.inspection) {
            Some(scan::Inspection::Attachments(_)) => return Self::Attachments,
            Some(scan::Inspection::CadRecovery) => return Self::CadRecovery,
            Some(scan::Inspection::Windows) => return Self::Windows,
            _ => {}
        }
        if let Some(a) = x.review.as_ref().and_then(|r| r.action.as_ref()) {
            if a.directory() {
                return if k.contains("Rust") {
                    Self::Rust
                } else if k.contains("JetBrains") {
                    Self::JetBrains
                } else {
                    Self::Packages
                };
            }
            if a.suggested() {
                return if k.contains("网页") || k.contains("调试缓存") || k.contains("弹幕应用缓存")
                {
                    Self::Web
                } else {
                    Self::Temp
                };
            }
            if a.maintenance() {
                return Self::Manual;
            }
            return if k.starts_with(tr("版本组")) || k.starts_with(tr("重复组")) {
                Self::Copies
            } else {
                Self::Zip
            };
        }
        if k.starts_with(tr("版本组")) || k.starts_with(tr("重复组")) {
            Self::Documents
        } else if k.contains("版本目录") {
            Self::Documents
        } else if x
            .path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
            || x.advice.contains("压缩包")
        {
            Self::Archives
        } else if [
            "Rust",
            "Python",
            "Conda",
            "Cargo",
            "Gradle",
            "Android",
            "NuGet",
            ".NET",
            "CMake",
            "JetBrains",
            "Node",
            "npm",
            "pip",
            "uv ",
            "Next.js",
            "自定义",
        ]
        .iter()
        .any(|v| k.contains(v))
        {
            Self::Development
        } else if [
            "Windows",
            "回收站",
            "打印",
            "转储",
            "DirectX",
            "NVIDIA",
            "图标",
            "缩略图",
        ]
        .iter()
        .any(|v| k.contains(v))
        {
            Self::System
        } else if k.contains("大文件") || k.contains("安装包") || x.path == x.sample {
            Self::Other
        } else {
            Self::Programs
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Temp => "临时文件与旧日志",
            Self::Web => "应用网页缓存",
            Self::Manual => "谨慎清理",
            Self::Rust => "旧 Rust 构建缓存",
            Self::JetBrains => "JetBrains 旧版本缓存",
            Self::Packages => "npm 与 pip 下载缓存",
            Self::Zip => "已完整解压的 ZIP",
            Self::Copies => "重复文件与多版本旧稿",
            Self::Attachments => "聊天附件",
            Self::CadRecovery => "CAD 自动保存与备份文件",
            Self::Windows => "Windows 磁盘清理",
            Self::Development => "开发环境与在用构建",
            Self::Programs => "应用与运行数据",
            Self::System => "系统维护与回收站",
            Self::Archives => "保留的压缩包",
            Self::Documents => "保留的原件与版本",
            Self::Other => "其他大文件与安装包",
        }
    }
    fn reason(self) -> &'static str {
        match self {
            Self::Manual => "清理前请核对用途",
            Self::Temp => "已过期的临时文件",
            Self::Web => "应用已退出，缓存可重新生成",
            Self::Rust => "整组回收，下次需要重新编译",
            Self::JetBrains => "再次启动旧版本时需要重新索引",
            Self::Packages => "离线安装可能受影响",
            Self::Zip => "保留已解压的文件",
            Self::Copies => "内容相同，保留原件",
            Self::Attachments => "按月查看，可定位原文件",
            Self::CadRecovery => "可能用于恢复图纸或其他文件",
            Self::Windows => "由系统评估并确认清理",
            Self::Development => "近期写入、包含成品或无法确认归属",
            Self::Programs => "应用占用或未能确认可以重建",
            Self::System => "由系统管理，单独核对",
            Self::Archives => "内容有差异或无法完整核对",
            Self::Documents => "保留对照文件、不同内容或重要版本",
            Self::Other => "仅供核对，不按大小删除",
        }
    }
    fn automatic(self) -> bool {
        matches!(self, Self::Temp | Self::Web)
    }
    fn selectable(self) -> bool {
        self <= Self::Copies
    }
}
struct Block {
    row: Item,
    members: Option<Arc<[(PathBuf, u64)]>>,
}
struct Section {
    kind: Category,
    title: String,
    blocks: Vec<Block>,
    bytes: u64,
    units: usize,
}
impl Section {
    fn iter(&self) -> impl Iterator<Item = (&PathBuf, u64)> {
        self.blocks.iter().flat_map(|b| {
            let bucket = b
                .members
                .as_deref()
                .into_iter()
                .flatten()
                .map(|(p, n)| (p, *n));
            bucket.chain(b.members.is_none().then_some((&b.row.path, b.row.bytes)))
        })
    }
    fn partial(&self, picked: &HashSet<PathBuf>) -> usize {
        self.iter().filter(|(p, _)| picked.contains(*p)).count()
    }
}
#[derive(Default)]
pub(super) struct Board {
    pub page: Page,
    pub scope: Scope,
    pub filters: [HWND; 3],
    groups: Vec<Section>,
    chosen: HashSet<PathBuf>,
    pub list: HWND,
    pub finish: HWND,
    pub bin: HWND,
    pub save: HWND,
    pub cursor: usize,
    pub issues: Vec<Item>,
    pub moved: u64,
    pub requested: usize,
    pub after: Option<u64>,
    pub stopped: bool,
}
impl Board {
    pub fn reset(&mut self) {
        self.page = Page::Off;
        self.scope = Scope::All;
        self.cursor = 0;
        self.groups.clear();
        self.chosen.clear();
        self.issues.clear();
        self.moved = 0;
        self.requested = 0;
        self.after = None;
        self.stopped = false;
    }
    pub fn complete(&mut self) {
        self.groups.clear();
        self.chosen.clear();
        self.page = Page::Done;
    }
    pub fn load(&mut self, input: Vec<Item>) {
        self.reset();
        let mut map = BTreeMap::<(Category, String), Vec<Block>>::new();
        let mut distinct = HashSet::new();
        for row in input {
            if !distinct.insert(row.path.clone()) {
                continue;
            }
            let category = Category::classify(&row);
            let members = row.review.as_ref().and_then(|r| match &r.inspection {
                scan::Inspection::Attachments(files) => Some(files.clone()),
                _ => r.action.as_ref().and_then(Action::members).map(Arc::from),
            });
            // Keep independently selectable applications separate, including multiple profiles
            // of the same application in a single row. Never group by a user-supplied file name.
            let title = match category {
                Category::Web
                | Category::Temp
                | Category::Packages
                | Category::Manual
                | Category::Attachments
                | Category::Windows => row.kind.clone(),
                Category::Copies if row.kind.starts_with(tr("版本组")) => {
                    "内容相同的旧版本".into()
                }
                Category::Copies => "重复的大文件".into(),
                _ => category.name().to_owned(),
            };
            map.entry((category, title))
                .or_default()
                .push(Block { row, members });
        }
        for ((kind, title), mut blocks) in map {
            blocks.sort_by_key(|x| std::cmp::Reverse(x.row.bytes));
            let bytes = blocks
                .iter()
                .map(|x| x.row.bytes)
                .fold(0u64, u64::saturating_add);
            let units = blocks
                .iter()
                .map(|x| x.members.as_ref().map_or(1, |v| v.len()))
                .sum();
            let section = Section {
                kind,
                title,
                blocks,
                bytes,
                units,
            };
            if kind.automatic() {
                self.chosen.extend(section.iter().map(|(p, _)| p.clone()));
            }
            self.groups.push(section);
        }
        self.groups.sort_by_cached_key(|g| {
            let attachment = g.kind == Category::Attachments;
            let mut parts = g.title.split(" · ");
            let month = attachment.then(|| {
                (
                    parts.next().unwrap_or_default().to_owned(),
                    std::cmp::Reverse(parts.next().unwrap_or_default().to_owned()),
                )
            });
            (
                !g.kind.selectable(),
                !g.kind.automatic(),
                !attachment,
                month,
                std::cmp::Reverse(g.bytes),
            )
        });
        // Never silently take the user from a cleanup scan to the read-only inventory.
        self.page = Page::Select;
    }
    pub fn group_indices(&self) -> Vec<usize> {
        let selectable = self.page == Page::Select;
        self.groups
            .iter()
            .enumerate()
            .filter_map(|(i, g)| {
                (if selectable {
                    self.scope.includes(g.kind)
                } else {
                    !g.kind.selectable()
                })
                .then_some(i)
            })
            .collect()
    }
    pub(super) fn any_eligible(&self) -> bool {
        self.groups.iter().any(|g| g.kind.selectable())
    }
    pub(super) fn any_held(&self) -> bool {
        self.groups.iter().any(|g| !g.kind.selectable())
    }
    pub(super) fn attachments_only(&self) -> bool {
        !self.groups.is_empty() && self.groups.iter().all(|g| g.kind == Category::Attachments)
    }
    fn stats(&self) -> (usize, u64) {
        self.groups
            .iter()
            .filter(|g| self.scope.includes(g.kind))
            .flat_map(Section::iter)
            .filter(|(p, _)| self.chosen.contains(*p))
            .fold((0, 0), |(n, b), (_, size)| (n + 1, b.saturating_add(size)))
    }
    pub fn choices(&self) -> Vec<(Action, u64)> {
        if self.page != Page::Select {
            return Vec::new();
        }
        self.actions_for(None, &self.chosen)
    }
    pub(super) fn actions_for(
        &self,
        index: Option<usize>,
        chosen: &HashSet<PathBuf>,
    ) -> Vec<(Action, u64)> {
        let mut result = Vec::new();
        for (i, group) in self.groups.iter().enumerate() {
            if !self.scope.includes(group.kind) || index.is_some_and(|n| n != i) {
                continue;
            }
            for b in &group.blocks {
                let Some(a) = b.row.review.as_ref().and_then(|r| r.action.as_ref()) else {
                    continue;
                };
                if let Some(selected) = a.matching(chosen) {
                    let size = b.members.as_ref().map_or(b.row.bytes, |v| {
                        v.iter()
                            .filter(|(p, _)| chosen.contains(p))
                            .map(|(_, n)| *n)
                            .sum()
                    });
                    result.push((selected, size));
                }
            }
        }
        result
    }
    pub fn group_name(&self, index: usize) -> &str {
        &self.groups[index].title
    }
    pub(super) fn has_page_items(&self) -> bool {
        self.groups.iter().any(|g| self.scope.includes(g.kind))
    }
    pub(super) fn recommended_count(&self) -> usize {
        self.groups
            .iter()
            .filter(|g| g.kind.automatic())
            .map(|g| g.units)
            .sum()
    }
    pub(super) fn toggle_all(&mut self) {
        if self.page != Page::Select || self.scope == Scope::Cautious {
            return;
        }
        let add = self
            .groups
            .iter()
            .any(|g| g.kind.automatic() && g.partial(&self.chosen) < g.units);
        // A single click on the recommended control must never grant consent
        // for a manual group, or silently erase a previous manual selection.
        for g in self.groups.iter().filter(|g| g.kind.automatic()) {
            for (p, _) in g.iter() {
                if add {
                    self.chosen.insert(p.clone());
                } else {
                    self.chosen.remove(p);
                }
            }
        }
    }
    pub fn toggle_group(&mut self, index: usize) {
        if self.page != Page::Select {
            return;
        }
        let Some(g) = self
            .groups
            .get(index)
            .filter(|g| self.scope.includes(g.kind))
        else {
            return;
        };
        let choose = g.partial(&self.chosen) != g.units;
        for (p, _) in g.iter() {
            if choose {
                self.chosen.insert(p.clone());
            } else {
                self.chosen.remove(p);
            }
        }
    }
    fn detail_rows(&self, index: usize) -> Vec<Item> {
        let g = &self.groups[index];
        let mut out = Vec::with_capacity(g.units);
        for block in &g.blocks {
            if let Some(entries) = block.members.as_deref() {
                for (p, len) in entries {
                    let mut r = block.row.clone();
                    r.path = p.clone();
                    r.sample = p.clone();
                    r.count = 1;
                    r.bytes = *len;
                    if let Some(review) = &mut r.review {
                        review.detail = format!("{}  ·  {}", r.kind, r.advice);
                    }
                    out.push(r);
                }
            } else {
                out.push(block.row.clone());
            }
        }
        out.sort_by_key(|item| std::cmp::Reverse(item.bytes));
        out
    }
    pub fn panel(&self) -> bool {
        matches!(
            self.page,
            Page::Select | Page::Inspect | Page::Working | Page::Done
        )
    }
}
impl State {
    pub(super) fn grouped(&self) -> bool {
        self.volume_mode() || self.mode == Mode::Smart
    }
    fn subject(&self) -> String {
        match self.mode {
            Mode::Drive => self
                .current_disk
                .as_ref()
                .map(|d| format!("{} 盘", &d.root.to_string_lossy()[..1]))
                .unwrap_or_else(|| "本地磁盘".into()),
            Mode::Example => "体验样例".into(),
            _ => "文件夹".into(),
        }
    }
    pub(super) fn switch_scope(&mut self, id: usize) {
        if self.job.is_some() || !matches!(self.board.page, Page::Select | Page::Inspect) {
            return;
        }
        let next = match id {
            TAB_AUTO => Scope::Recommended,
            TAB_MANUAL => Scope::Cautious,
            TAB_ALL => Scope::All,
            _ => return,
        };
        if next != Scope::All && !self.board.groups.iter().any(|g| next.includes(g.kind)) {
            return;
        }
        self.board.scope = next;
        self.board.cursor = 0;
        self.board.page = Page::Select;
        self.show_groups();
    }
    pub(super) fn show_groups(&mut self) {
        self.reviewing = self.board.page == Page::Inspect;
        self.rows.clear();
        self.other_rows.clear();
        list::clear(self.table);
        set(self.detail, "");
        set(self.switch, "切换磁盘");
        set(self.retry, "重新扫描");
        self.populate_board();
        self.update_panel();
        self.toggle();
        let cursor = self.board.cursor;
        if cursor < self.board.group_indices().len()
            && matches!(self.board.page, Page::Select | Page::Inspect)
        {
            unsafe {
                SendMessageW(
                    self.board.list,
                    LVM_ENSUREVISIBLE,
                    Some(WPARAM(cursor)),
                    Some(LPARAM(0)),
                );
            }
        }
    }
    pub(super) fn populate_board(&self) {
        let b = &self.board;
        let inspect = b.page == Page::Inspect;
        let primary = b.page == Page::Select;
        let home = b.page == Page::Off;
        let headers = if home {
            ["本地磁盘", "已使用", "可用空间", "总容量", ""]
        } else if inspect && self.mode == Mode::Smart && b.attachments_only() {
            ["应用 · 月份 · 类型", "查看方式", "文件数", "占用空间", ""]
        } else if inspect {
            ["保护类别", "保护原因", "项目数", "占用空间", ""]
        } else {
            ["清理类别", "处理方式", "清理影响", "已选 / 总数", "大小"]
        };
        let table = b.list;
        unsafe {
            SendMessageW(table, WM_SETREDRAW, Some(WPARAM(0)), None);
        }
        list::clear(table);
        category_paint::checks(
            table,
            primary && b.any_eligible(),
            self.dpi,
            self.visual.palette.get(),
        );
        for (i, name) in headers.iter().enumerate() {
            list::heading(table, i, name, 0, false);
        }
        if home {
            for (i, disk) in self.cards.iter().enumerate() {
                let letter = scan::drive::root_letter(&disk.root).unwrap() as char;
                let cells = [
                    format!(
                        "{}  ({letter}:)",
                        if disk.system {
                            "系统盘"
                        } else {
                            "本地磁盘"
                        }
                    ),
                    format!(
                        "{}%",
                        100u128.saturating_sub(
                            u128::from(disk.free) * 100 / u128::from(disk.total.max(1))
                        )
                    ),
                    size(disk.free),
                    size(disk.total),
                ];
                for (col, value) in cells.iter().enumerate() {
                    list::cell(table, i, col as i32, value);
                }
            }
        } else if primary || inspect {
            for (slot, i) in b.group_indices().into_iter().enumerate() {
                let g = &b.groups[i];
                let reason = match g.kind {
                    Category::Temp if g.title.contains("日志") => "已过期的运行日志",
                    Category::Temp => "超过 7 天未修改",
                    Category::Web => "可重新生成",
                    Category::Manual => g.blocks.first().map_or(g.kind.reason(), |x| x.row.advice),
                    _ => g.kind.reason(),
                };
                list::cell(table, slot, 0, &g.title);
                if inspect {
                    list::cell(table, slot, 1, reason);
                    list::cell(table, slot, 2, &format!("{} 项", g.units));
                    let bytes = if g.kind == Category::Windows && g.bytes == 0 {
                        "由系统评估".into()
                    } else {
                        size(g.bytes)
                    };
                    list::cell(table, slot, 3, &bytes);
                } else {
                    list::cell(
                        table,
                        slot,
                        1,
                        if g.kind.automatic() {
                            "推荐清理"
                        } else {
                            "谨慎清理"
                        },
                    );
                    list::cell(table, slot, 2, reason);
                    list::cell(table, slot, 4, &size(g.bytes));
                }
            }
            if !b.group_indices().is_empty() {
                let slot = b.cursor.min(b.group_indices().len() - 1);
                let item = LVITEMW {
                    stateMask: LVIS_FOCUSED,
                    state: LVIS_FOCUSED,
                    ..Default::default()
                };
                unsafe {
                    SendMessageW(
                        table,
                        LVM_SETITEMSTATE,
                        Some(WPARAM(slot)),
                        Some(LPARAM(&item as *const _ as isize)),
                    );
                }
            }
        }
        unsafe {
            SendMessageW(table, WM_SETREDRAW, Some(WPARAM(1)), None);
            let _ = InvalidateRect(Some(table), None, true);
        }
    }
    pub(super) fn update_panel(&self) {
        let b = &self.board;
        let title = self.subject();
        match b.page {
            Page::Select | Page::Inspect => {
                let primary = b.page == Page::Select;
                let monthly = self.mode == Mode::Smart && b.attachments_only();
                let indices = b.group_indices();
                let (count, total) = indices
                    .iter()
                    .map(|&i| &b.groups[i])
                    .fold((0usize, 0u64), |(n, size), g| {
                        (n + g.units, size.saturating_add(g.bytes))
                    });
                let (n, bytes) = b.stats();
                let held: usize = b
                    .groups
                    .iter()
                    .filter(|g| !g.kind.selectable())
                    .map(|g| g.units)
                    .sum();
                set(
                    self.back,
                    if primary || monthly {
                        "返回选盘"
                    } else {
                        "返回清理"
                    },
                );
                set(self.review, &format!("强制保护  ({held})"));
                set(
                    self.recycle,
                    if b.scope == Scope::All {
                        "一键清理"
                    } else {
                        "清理本页"
                    },
                );
                set(self.all, "全选推荐项");
                let rec = b.recommended_count();
                let rec_checked: usize = b
                    .groups
                    .iter()
                    .filter(|g| g.kind.automatic())
                    .map(|g| g.partial(&b.chosen))
                    .sum();
                let rec_bytes: u64 = b
                    .groups
                    .iter()
                    .filter(|g| g.kind.automatic())
                    .map(|g| g.bytes)
                    .fold(0, u64::saturating_add);
                let cautious = b
                    .groups
                    .iter()
                    .filter(|g| Scope::Cautious.includes(g.kind))
                    .map(|g| g.bytes)
                    .fold(0u64, u64::saturating_add);
                let overall = rec_bytes.saturating_add(cautious);
                self.visual
                    .buttons
                    .selected
                    .set(if primary { b.scope as usize } else { 3 });
                for (i, (button, caption)) in b
                    .filters
                    .into_iter()
                    .zip([
                        format!("全部可清理   {}", size(overall)),
                        format!("推荐清理   {}", size(rec_bytes)),
                        format!("谨慎清理   {}", size(cautious)),
                    ])
                    .enumerate()
                {
                    set(button, &caption);
                    unsafe {
                        let _ = EnableWindow(
                            button,
                            i == 0 || i == 1 && rec > 0 || i == 2 && cautious > 0,
                        );
                        let _ = InvalidateRect(Some(button), None, false);
                    }
                }
                let heading = if monthly {
                    format!("聊天附件 · {count} 个文件 · {}", size(total))
                } else if !primary {
                    format!("{title} · 强制保护 ({count})")
                } else if count == 0 {
                    format!("{title} · 暂无可清理项")
                } else {
                    format!("{title} · 空间清理")
                };
                set(self.summary, &heading);
                let hint = if monthly {
                    "按月份和类型选择一行查看明细。仅统计占用，不会回收附件。".into()
                } else if !primary {
                    "本轮不会处理这些项目。点开类别可查看具体原因和位置。".into()
                } else if count == 0 {
                    if held > 0 {
                        format!(
                            "本次有 {held} 项需保留。点“强制保护”查看原因，程序占用的项目可在退出应用后复查。"
                        )
                    } else {
                        "本次扫描没有发现符合规则的文件。可以重新扫描或更换位置。".into()
                    }
                } else {
                    match b.scope {
                        Scope::All if rec == 0 => {
                            "这些项目需要手动勾选。点开类别可核对明细。".into()
                        }
                        Scope::All => {
                            "推荐清理默认勾选，谨慎清理请自行勾选。点开类别可核对明细。".into()
                        }
                        Scope::Recommended => {
                            "只回收本页勾选的推荐项。要合并其他类别，请返回“全部可清理”。".into()
                        }
                        Scope::Cautious => {
                            "请核对清理影响。确认时只回收本页勾选项，不会处理推荐项。".into()
                        }
                    }
                };
                set(self.subhead, &hint);
                set(self.notice, &self.result_message);
                set(
                    self.status,
                    &if monthly {
                        "优先使用文件夹中的年月，缺少年月时按本地修改时间归类。".into()
                    } else if !primary {
                        "保留项不会加入清理。".into()
                    } else if count == 0 {
                        "没有可勾选的项目".into()
                    } else if n == 0 {
                        "尚未选择，请勾选要清理的类别。".into()
                    } else {
                        format!("已选 {n} 项    {}    ·    移入回收站", size(bytes))
                    },
                );
                unsafe {
                    let _ = EnableWindow(self.recycle, primary && n != 0);
                    let _ = EnableWindow(self.all, primary && rec != 0);
                    SendMessageW(
                        self.all,
                        BM_SETCHECK,
                        Some(WPARAM(if rec_checked == 0 {
                            0
                        } else if rec_checked == rec {
                            1
                        } else {
                            2
                        })),
                        None,
                    );
                }
                if primary {
                    for (slot, &i) in indices.iter().enumerate() {
                        let g = &b.groups[i];
                        let k = g.partial(&b.chosen);
                        let unit = if matches!(
                            g.kind,
                            Category::Rust | Category::Packages | Category::JetBrains
                        ) {
                            " 组"
                        } else {
                            ""
                        };
                        let mark = if k == 0 {
                            1
                        } else if k == g.units {
                            2
                        } else {
                            3
                        };
                        let count = if mark == 3 {
                            format!("{k} / {}{unit}", g.units)
                        } else {
                            format!("{k} / {}{unit}", g.units)
                        };
                        list::cell(b.list, slot, 3, &count);
                        category_paint::set_mark(b.list, slot, mark);
                    }
                }
            }
            Page::Working => {
                set(self.summary, &format!("{title} · 正在清理"));
                set(
                    self.subhead,
                    "正在复核文件并移入回收站。停止后，已完成的操作仍然保留。",
                );
                set(
                    self.status,
                    &format!(
                        "已处理 {} / {} 项，跳过 {} 项",
                        self.recycled + self.failed,
                        b.requested,
                        self.failed
                    ),
                );
            }
            Page::Done => {
                let left = b.requested.saturating_sub(self.recycled + self.failed);
                let label = if b.stopped {
                    "清理已停止"
                } else if self.failed != 0 {
                    "部分项目未处理"
                } else {
                    "清理完成"
                };
                let delta = match (self.before_free, b.after) {
                    (Some(x), Some(y)) if y >= x => format!("+{}", size(y - x)),
                    (Some(x), Some(y)) => format!("−{}", size(x - y)),
                    _ => "未取得".to_owned(),
                };
                set(self.summary, &format!("{title} · {label}"));
                set(
                    self.subhead,
                    &format!(
                        "已回收 {} 项，共 {}。跳过 {} 项，未处理 {left} 项。",
                        self.recycled,
                        size(b.moved),
                        self.failed
                    ),
                );
                set(self.notice, &format!("本盘可用空间变化   {delta}"));
                set(self.status, "回收站仍可能占用本盘空间。可从回收站还原。");
                set(self.review, &format!("查看跳过原因 ({})", self.failed));
                set(b.finish, "完成");
            }
            _ => {}
        }
    }
    pub(super) fn toggle_row(&mut self, pos: usize) {
        if self.job.is_some() || self.board.page != Page::Select {
            return;
        }
        if let Some(&index) = self.board.group_indices().get(pos) {
            self.board.toggle_group(index);
            self.update_panel();
        }
    }
    pub(super) fn open_row(&mut self, pos: usize) {
        if self.job.is_some() {
            return;
        }
        if self.board.page == Page::Off && !self.results {
            if let Some(d) = self.cards.get(pos) {
                let id = controls::drive_id(d);
                self.switch_drive(id);
            }
            return;
        }
        if !matches!(self.board.page, Page::Select | Page::Inspect) {
            return;
        }
        let Some(&index) = self.board.group_indices().get(pos) else {
            return;
        };
        self.board.cursor = pos;
        self.rows = self.board.detail_rows(index);
        self.board.page = Page::Files(index);
        self.show_detail_page();
    }
    pub(super) fn show_detail_page(&mut self) {
        let issues = self.board.page == Page::Issues;
        let title = match self.board.page {
            Page::Files(i) => self.board.group_name(i).to_owned(),
            Page::Issues => "跳过原因".to_owned(),
            _ => return,
        };
        self.reviewing = issues || !self.rows.iter().any(eligible);
        self.saved_checks.clear();
        self.saved_index = 0;
        if !self.reviewing {
            self.saved_checks.extend(
                self.rows
                    .iter()
                    .filter(|r| self.board.chosen.contains(&r.path))
                    .map(|r| r.path.clone()),
            );
        }
        self.refresh_results();
        set(
            self.summary,
            &format!("{}  ·  {} 项", title, self.rows.len()),
        );
        set(
            self.subhead,
            if issues {
                "以下项目未完成回收，请核对原因后重新扫描。"
            } else if self.rows.first().is_some_and(Item::is_attachment) {
                "仅统计本月附件。选择文件可打开所在位置，附件不会加入清理。"
            } else if self.rows.first().is_some_and(Item::windows_cleanup) {
                "选择项目后打开 Windows 磁盘清理，由系统评估并确认。"
            } else if self.reviewing {
                "强制保护    选择项目查看保留原因和位置。"
            } else {
                if self.rows.iter().any(preferred) {
                    "推荐清理    可取消单个文件，完成选择后返回分类。"
                } else {
                    "谨慎清理    请核对用途。“清理本类”只处理本页勾选的项目。"
                }
            },
        );
        set(
            self.back,
            if issues {
                "返回结果"
            } else {
                "返回分类"
            },
        );
        set(self.all, "全选本类");
        set(self.recycle, "清理本类");
        self.selection_changed();
    }
    pub(super) fn board_back(&mut self) {
        match self.board.page {
            Page::Files(i) => {
                let can = self.board.groups[i].kind.selectable();
                if can {
                    for (idx, row) in self.rows.iter().enumerate() {
                        if eligible(row) && self.checked(idx) {
                            self.board.chosen.insert(row.path.clone());
                        } else {
                            self.board.chosen.remove(&row.path);
                        }
                    }
                }
                self.board.page = if can { Page::Select } else { Page::Inspect };
                self.show_groups();
            }
            Page::Issues => {
                self.board.page = Page::Done;
                self.show_groups();
            }
            Page::Inspect => {
                if self.mode == Mode::Smart && self.board.attachments_only() {
                    self.home(None);
                    return;
                }
                self.board.cursor = 0;
                self.board.page = Page::Select;
                self.show_groups();
            }
            Page::Select | Page::Done => self.home(None),
            _ => {}
        }
    }
    pub(super) fn show_other(&mut self) {
        if self.job.is_some() {
            return;
        }
        match self.board.page {
            Page::Select if self.board.any_held() => {
                self.board.cursor = 0;
                self.board.page = Page::Inspect;
                self.show_groups();
            }
            Page::Inspect | Page::Issues => self.board_back(),
            Page::Done if !self.board.issues.is_empty() => {
                self.rows = self.board.issues.clone();
                self.board.page = Page::Issues;
                self.show_detail_page();
            }
            _ => {}
        }
    }
    pub(super) fn detail_actions(&self) {
        let selected = self.selection();
        self.location_caption(selected);
        visible(
            self.location,
            selected.is_some_and(|row| row.advice != "不自动清空"),
        );
        visible(
            self.other,
            selected.is_some_and(|r| r.review.as_ref().is_some_and(|v| v.other.is_some())),
        );
        if self.reviewing {
            set(
                self.status,
                if self.board.page == Page::Issues {
                    "本次未处理"
                } else {
                    "强制保护，无法勾选"
                },
            );
            return;
        }
        let mut checked = 0;
        let mut bytes = 0u64;
        for (i, row) in self.rows.iter().enumerate() {
            if self.checked(i) && eligible(row) {
                checked += 1;
                bytes = bytes.saturating_add(row.bytes);
            }
        }
        unsafe {
            SendMessageW(
                self.all,
                BM_SETCHECK,
                Some(WPARAM(if checked == 0 {
                    0
                } else if checked == self.rows.len() {
                    1
                } else {
                    2
                })),
                None,
            );
            let _ = EnableWindow(self.recycle, checked > 0);
        }
        set(
            self.status,
            &format!("已选 {checked} 项  ·  {}", size(bytes)),
        );
        set(self.recycle, "清理本类");
    }
}
