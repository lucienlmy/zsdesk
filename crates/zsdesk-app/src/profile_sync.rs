//! Manual WebDAV snapshots. The app host is the only writer during restore:
//! live windows and desktop guards must be gone before their state is replaced.
use crate::storage;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use zsdesk_core::i18n::text as tr;
use zsdesk_core::model::{
    desktop::{DesktopConfig, FenceSource, CONFIG_VERSION},
    explorer::{Bookmark, ExplorerUi, ShellLocation},
};

mod dav;
mod dialog;
#[cfg(test)]
mod tests;
pub(crate) use dialog::show;

const LIMIT: usize = 8 * 1024 * 1024;
const FORMAT: &str = "zsdesk-sync-v1";
const PENDING: &str = "webdav-pending.json";
const BACKUP: &str = "webdav-backup";
const CONFIG: &str = "webdav.json";
const STATUS: &str = "webdav-status.txt";

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Account {
    enabled: bool,
    folder: String,
    user: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    format: String,
    bookmarks: Vec<Bookmark>,
    settings: Value,
    desktop: Option<DesktopConfig>,
}

fn checked_path(path: &Path) -> bool {
    let text = path.as_os_str().to_string_lossy();
    path.is_absolute()
        && text.len() <= 32768
        && !text.contains('\0')
        && !text.starts_with(r"\\.\")
        && !text.starts_with(r"\\?\GLOBALROOT")
}
pub(crate) fn validate_target(target: &ShellLocation) -> Result<()> {
    let valid = match target {
        ShellLocation::ThisPc => true,
        ShellLocation::Path(p) => checked_path(p),
        ShellLocation::Search { query, scope } => {
            !query.contains('\0')
                && query.len() <= 32768
                && scope.as_ref().is_none_or(|p| checked_path(p))
        }
        ShellLocation::Shell {
            parsing_name,
            title,
            pidl,
        } => {
            pidl.is_none()
                && !title.contains('\0')
                && !parsing_name.contains('\0')
                && (parsing_name.starts_with("::{")
                    || parsing_name
                        .get(..6)
                        .is_some_and(|p| p.eq_ignore_ascii_case("shell:")))
        }
    };
    ensure!(valid, "{}", tr("收藏目标无效或仅适用于本机"));
    Ok(())
}
pub(crate) fn validate_bookmarks(items: &[Bookmark]) -> Result<()> {
    validate_bookmark_tree(items, validate_target)
}
pub(crate) fn validate_bookmark_tree(items: &[Bookmark], check: fn(&ShellLocation) -> Result<()>) -> Result<()> {
    ensure!(items.len() <= 20000, "{}", tr("收藏条目过多"));
    let all: HashMap<_, _> = items.iter().map(|b| (b.id, b)).collect();
    ensure!(all.len() == items.len(), "{}", tr("收藏编号重复"));
    for b in items {
        ensure!(
            b.id < u64::MAX - 100_000
                && !b.display_name.contains('\0')
                && b.display_name.len() <= 32768,
            "{}",
            tr("收藏项无效")
        );
        check(&b.target)?;
        let mut parent = b.parent_id;
        let mut depth = 0;
        while let Some(id) = parent {
            depth += 1;
            ensure!(
                id != b.id && depth <= 125,
                "{}",
                tr("收藏分类层级过深或存在循环")
            );
            parent = all
                .get(&id)
                .filter(|p| p.is_folder)
                .context(tr("收藏分类不存在"))?
                .parent_id;
        }
    }
    Ok(())
}

// Deliberately exclude user commands, Shell associations, process paths, recent
// folders, window coordinates, search results, credentials and machine-specific state.
const PREFS: &[&str] = &[
    "language",
    "tab_placement",
    "side_tabs_width",
    "side_tabs_compact",
    "dense_side_tabs",
    "reuse_folder_tabs",
    "limit_folder_tabs",
    "auto_name_width",
    "quick_sort_bar",
    "media_resolution",
    "folder_pin_bar",
    "folder_color_marks",
    "thumbnail_folder_sizes",
    "ctrl_click_folder_tab",
    "dual_pane",
    "pane_ratio",
    "double_click_close_tab",
    "right_click_close_tab",
    "right_click_empty_strip_close_tab",
    "open_folders_in_new_tab",
    "new_tab_sources",
    "navigation_spacing",
    "navigation_style",
    "file_size_unit",
    "confirm_close_tab",
    "confirm_close_window",
    "double_click_blank_up",
    "single_click_blank_up",
    "close_window_on_last_tab",
    "show_tab_count",
    "show_tab_list",
    "tab_selection_emphasis",
    "tab_style",
    "mouse_gestures",
    "everything_folder_sizes",
    "show_tree",
    "tree_width",
    "show_bookmarks",
    "bookmarks_on_right",
    "navigation_divider",
    "interface_text_percent",
    "bookmarks_width",
    "show_preview",
    "preview_width",
    "details_width",
    "system_details_pane",
    "hide_file_colors",
    "show_details",
    "columns",
    "search_all_files",
    "search_switch_scope",
    "search_applications",
    "search_backend",
    "search_include_development",
    "search_index_metadata",
    "search_pinyin_initials",
    "search_idle_seconds",
    "space_preview",
    "hover_preview",
    "archives_open_externally",
    "preview_provider",
    "navigation_auto_expand",
    "navigation_show_libraries",
    "navigation_show_recycle_bin",
    "navigation_show_network",
    "navigation_expand_this_pc",
    "appearance",
    "pinned_folders",
    "file_colors",
    "local_shortcuts",
    "command_bar",
    "startup_location",
    "new_tab_location",
];
// Reuse the same concrete serde codecs as the on-disk session. This
// conversion is only needed during a manual transfer or queued restore.
fn settings_json(ui: &ExplorerUi) -> Result<Value> {
    let json = serde_json::to_vec_pretty(ui)?;
    Ok(serde_json::from_slice(&json)?)
}
fn preferences(ui: &ExplorerUi) -> Result<Value> {
    let mut value = settings_json(ui)?;
    let fields = value.as_object_mut().unwrap();
    fields.retain(|k, _| PREFS.contains(&k.as_str()));
    if let Some(bar) = fields.get_mut("command_bar").and_then(Value::as_object_mut) {
        bar.retain(|key, _| matches!(key.as_str(), "visible" | "hidden_items"));
    }
    // Some optional values are omitted by serde; null means reset an old preference.
    fields.entry("new_tab_sources").or_insert(Value::Null);
    Ok(value)
}
fn merge_settings(local: &ExplorerUi, prefs: &Value) -> Result<ExplorerUi> {
    let mut value = settings_json(local)?;
    let map = prefs.as_object().context(tr("同步设置格式错误"))?;
    for (key, item) in map {
        ensure!(
            PREFS.contains(&key.as_str()),
            "{}",
            tr("同步数据含有不支持的设置")
        );
        if key == "command_bar" {
            for (field, setting) in item.as_object().context(tr("同步设置格式错误"))? {
                ensure!(
                    matches!(field.as_str(), "visible" | "hidden_items"),
                    "{}",
                    tr("同步数据含有不支持的设置")
                );
                value[key][field] = setting.clone();
            }
        } else {
            value[key] = item.clone();
        }
    }
    let encoded = serde_json::to_string(&value)?;
    drop(value);
    let ui: ExplorerUi = serde_json::from_str(&encoded)?;
    ensure!(
        (0..=10000).contains(&ui.side_tabs_width)
            && (0..=10000).contains(&ui.preview_width.unwrap_or(0))
            && (0..=10000).contains(&ui.details_width.unwrap_or(0))
            && (0..=10000).contains(&ui.tree_width)
            && (0..=10000).contains(&ui.bookmarks_width)
            && ui.pinned_folders.iter().all(|p| checked_path(p))
            && ui.file_colors.keys().all(|p| checked_path(p))
            && ui
                .local_shortcuts
                .values()
                .all(|name| name.len() <= 256 && !name.contains('\0')),
        "{}",
        tr("同步设置格式错误")
    );
    Ok(ui)
}
// Local session imports share the explicit preference allowlist. Keep commands,
// process paths and integration switches owned by the destination profile.
pub(crate) fn imported_ui(local: &ExplorerUi, source: &ExplorerUi) -> Result<ExplorerUi> {
    merge_settings(local, &preferences(source)?)
}
fn read_limited(path: &Path) -> Result<Vec<u8>> {
    read_bounded(path, LIMIT)
}
fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut buf)?;
    ensure!(buf.len() <= limit, "{}", tr("同步数据超过 8 MiB"));
    Ok(buf)
}
fn load_account(profile: &Path) -> Result<Account> {
    let path = profile.with_file_name(CONFIG);
    if !path.try_exists()? {
        return Ok(Account::default());
    }
    Ok(serde_json::from_slice(&read_limited(&path)?)?)
}
fn store_account(profile: &Path, account: &Account) -> Result<()> {
    if account.enabled || !account.folder.is_empty() {
        dav::endpoint(&account.folder)?;
    }
    ensure!(
        !account.user.contains(['\r', '\n', '\0', ':']),
        "{}",
        tr("WebDAV 用户名无效")
    );
    storage::write_atomic(
        &profile.with_file_name(CONFIG),
        &serde_json::to_vec_pretty(account)?,
    )?;
    Ok(())
}

fn check_desktop(d: &DesktopConfig) -> Result<()> {
    ensure!(
        d.version == CONFIG_VERSION
            && d.next_id < u64::MAX - 100_000
            && d.fences.len() + d.stash.len() + d.released_items.len() <= 10000,
        "{}",
        tr("桌面格子布局无效")
    );
    let mut ids = std::collections::HashSet::new();
    for f in d.fences.iter().chain(&d.stash).chain(&d.released_items) {
        let p = &f.placement;
        ensure!(
            f.id.max(f.group) < u64::MAX - 100_000
                && ids.insert(f.id)
                && p.x.unsigned_abs() < 1_000_000
                && p.y.unsigned_abs() < 1_000_000
                && (0..=16384).contains(&p.width)
                && (0..=16384).contains(&p.height)
                && !f.title.contains('\0')
                && f.members.len() <= 5000,
            "{}",
            tr("桌面格子布局无效")
        );
        if let FenceSource::Folder { root } = &f.source {
            ensure!(checked_path(root), "{}", tr("桌面格子布局无效"));
        }
        ensure!(
            f.browse.as_ref().is_none_or(|p| checked_path(p))
                && f.members.iter().all(|s| !s.contains('\0')),
            "{}",
            tr("桌面格子布局无效")
        );
    }
    Ok(())
}
fn snapshot(profile: &Path) -> Result<Snapshot> {
    let mut session = if profile.try_exists()? {
        storage::load(profile)?
    } else {
        storage::default_session()
    };
    for b in &mut session.bookmarks {
        if let ShellLocation::Shell { pidl, .. } = &mut b.target {
            *pidl = None;
        }
    }
    let path = profile.with_file_name("desktop-fences.json");
    let desktop = if path.try_exists()? {
        let mut d: DesktopConfig = serde_json::from_slice(&read_limited(&path)?)?;
        d.settings.icons_hidden_by_zsdesk = false;
        d.settings.hidden = false;
        for f in d.fences.iter_mut().chain(&mut d.stash) {
            f.browse = None;
        }
        Some(d)
    } else {
        None
    };
    let result = Snapshot {
        format: FORMAT.into(),
        bookmarks: session.bookmarks,
        settings: preferences(&session.ui)?,
        desktop,
    };
    result.validate()?;
    Ok(result)
}
impl Snapshot {
    fn validate(&self) -> Result<()> {
        ensure!(self.format == FORMAT, "{}", tr("无法识别此同步文件"));
        validate_bookmarks(&self.bookmarks)?;
        merge_settings(&ExplorerUi::default(), &self.settings)?;
        if let Some(d) = &self.desktop {
            check_desktop(d)?;
        }
        Ok(())
    }
    fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec_pretty(self)?;
        ensure!(bytes.len() <= LIMIT, "{}", tr("同步数据超过 8 MiB"));
        Ok(bytes)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= LIMIT, "{}", tr("同步数据超过 8 MiB"));
        let data: Self = serde_json::from_slice(bytes).context(tr("无法识别此同步文件"))?;
        data.validate()?;
        Ok(data)
    }
}
fn fingerprint(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

#[derive(Serialize, Deserialize)]
struct Pending {
    before: String,
    remote: Snapshot,
}

fn queue(profile: &Path, data: Snapshot, before: &str) -> Result<()> {
    ensure!(!storage::portable::pending(profile), "已有待导入的旧版配置，请先取消或完全退出后重新启动");
    ensure!(
        fingerprint(&snapshot(profile)?.encode()?) == before,
        "{}",
        tr("本机配置已变化，请重新同步")
    );
    let path = profile.with_file_name(PENDING);
    ensure!(
        !path.try_exists()?,
        "{}",
        tr("已有待应用的配置，请先完全退出并重新启动")
    );
    data.validate()?;
    let bytes = serde_json::to_vec_pretty(&Pending {
        before: before.into(),
        remote: data,
    })?;
    // The local wrapper adds indentation and a fingerprint to the bounded remote file.
    ensure!(bytes.len() <= 2 * LIMIT, "{}", tr("同步数据超过 8 MiB"));
    storage::write_atomic(&path, &bytes)?;
    Ok(())
}

fn restore(profile: &Path) -> Result<()> {
    let pending = profile.with_file_name(PENDING);
    let incoming: Pending = serde_json::from_slice(&read_bounded(&pending, 2 * LIMIT)?)?;
    incoming.remote.validate()?;
    let current = snapshot(profile)?;
    let original = current.encode()?;
    let remote = incoming.remote;
    let backup = profile.with_file_name(BACKUP);
    let mut session = if profile.try_exists()? {
        storage::load(profile)?
    } else {
        storage::default_session()
    };
    let fences = profile.with_file_name("desktop-fences.json");
    let old_desktop = if fences.try_exists()? {
        Some(read_limited(&fences)?)
    } else {
        None
    };
    ensure!(
        fingerprint(&original) == incoming.before,
        "{}",
        tr("本机配置已变化，请重新同步")
    );
    session.ui = merge_settings(&session.ui, &remote.settings)?;
    session.bookmarks = remote.bookmarks;
    session.normalize();
    let desktop = if let Some(mut d) = remote.desktop {
        let local = current.desktop.unwrap_or_default();
        // Never inherit another machine's claim on OS icons or a hidden tray.
        d.settings.icons_hidden_by_zsdesk = if let Some(bytes) = &old_desktop {
            serde_json::from_slice::<DesktopConfig>(bytes)?
                .settings
                .icons_hidden_by_zsdesk
        } else {
            false
        };
        d.settings.hidden = false;
        d.settings.hide_tray = local.settings.hide_tray;
        // A layout may have been captured while automatic desktop grouping
        // was enabled. Changing that OS integration requires a local action.
        if !local.settings.organize && d.settings.organize {
            let (groups, mapped): (Vec<_>, Vec<_>) =
                d.fences.into_iter().partition(|f| f.is_desktop());
            d.fences = mapped;
            d.stash.extend(groups);
        } else if local.settings.organize && !d.settings.organize {
            d.fences.append(&mut d.stash);
        }
        d.settings.organize = local.settings.organize;
        d.normalize();
        Some(serde_json::to_vec_pretty(&d)?)
    } else {
        None
    };
    let folder = backup.join(format!(
        "{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
        std::process::id()
    ));
    fs::create_dir_all(&folder)?;
    if profile.try_exists()? {
        fs::copy(profile, folder.join("explorer-session.json"))?;
    }
    if let Some(bytes) = &old_desktop {
        storage::write_atomic(&folder.join("desktop-fences.json"), bytes)?;
    }
    storage::write_atomic(&folder.join("before.json"), &original)?;
    if let Some(bytes) = &desktop {
        storage::write_atomic(&fences, bytes)?;
    }
    if let Err(error) = storage::save(profile, &session) {
        if desktop.is_some() {
            match old_desktop {
                Some(bytes) => storage::write_atomic(&fences, &bytes)?,
                None => fs::remove_file(&fences)?,
            }
        }
        return Err(error);
    }
    fs::remove_file(pending)?;
    Ok(())
}
pub(crate) fn apply_pending(profile: &Path) {
    let pending = profile.with_file_name(PENDING);
    if !pending.is_file() {
        return;
    }
    let status = match restore(profile) {
        Ok(()) => tr("已恢复云端配置，原配置已备份至 webdav-backup").to_owned(),
        Err(e) => {
            // Keep the failed candidate for recovery, never retry it on every launch.
            let _ = fs::rename(
                pending,
                profile.with_file_name(format!("webdav-rejected-{}.json", std::process::id())),
            );
            format!("{} {e}", tr("恢复失败，已保留本机配置。"))
        }
    };
    let _ = storage::write_atomic(&profile.with_file_name(STATUS), status.as_bytes());
}

fn upload(profile: &Path, client: &dav::Client) -> Result<&'static str> {
    let bytes = snapshot(profile)?.encode()?;
    let tag = match client.read()? {
        Some((other, etag)) => {
            if other.encode()? == bytes {
                return Ok("本机与云端配置一致");
            }
            Some(etag.context(tr("服务器未提供强 ETag，已停止覆盖云端文件"))?)
        }
        None => None,
    };
    client.write(&bytes, tag.as_deref())?;
    Ok("已上传并校验云端配置")
}
fn download(profile: &Path, client: &dav::Client) -> Result<&'static str> {
    let local = snapshot(profile)?.encode()?;
    let (data, _) = client
        .read()?
        .context(tr("云端没有 ZSDesk-sync.json，请先上传"))?;
    if local == data.encode()? {
        return Ok("本机与云端配置一致");
    }
    queue(profile, data, &fingerprint(&local))?;
    Ok("已下载。请从托盘完全退出 ZSDesk 后重新启动，以应用配置。")
}
