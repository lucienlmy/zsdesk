use super::*;
use zsdesk_core::model::explorer::{Bookmark, BookmarkColor};
use zsdesk_ui::menus::{entry, menu, submenu, MenuItemSpec};
use zsdesk_windows::shell::open_path;
use super::navigation::window_text;
#[path="bookmark_import.rs"]
mod bookmark_import;
#[path="bookmark_dropdown.rs"]
mod bookmark_dropdown;

pub(super) const FOLDER_TIMER: usize = 0x5b54;
pub(super) fn valid_drop_count(count: usize) -> bool { (1..=32).contains(&count) }

pub(super) struct FolderJob {
    source: usize,
    tab: u64,
    epoch: u64,
    result: std::sync::mpsc::Receiver<Vec<ShellLocation>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for FolderJob {
    fn drop(&mut self) { self.cancel.store(true, std::sync::atomic::Ordering::Release); }
}

/// Local timestamp for default category names.
fn chrono_like_now()->String{
    let time=unsafe{windows::Win32::System::SystemInformation::GetLocalTime()};
    format!("{:04}-{:02}-{:02} {:02}:{:02}",time.wYear,time.wMonth,time.wDay,time.wHour,time.wMinute)
}

fn category_icon(color:BookmarkColor)->String{format!("bookmark-category-{}",color.key())}
fn category_colors(selected:BookmarkColor)->MenuItemSpec {
    use BookmarkColor::*;
    let choices=BookmarkColor::ALL.into_iter().map(|color|{
        let label=match color{
            Yellow=>"黄色（默认）",Orange=>"橙色",Red=>"红色",Pink=>"粉色",
            Purple=>"紫色",Blue=>"蓝色",Teal=>"青色",Green=>"绿色",Gray=>"灰色",
        };
        entry(zsdesk_core::i18n::text(label),&format!("bookmark-color-{}",color.key()),true,selected==color)
    }).collect();
    submenu(zsdesk_core::i18n::text("分类颜色"),choices).id(&category_icon(selected))
}

/// Menus carry bookmark IDs so a reorder cannot redirect a command to another entry.
fn dropdown_items(bookmarks:&[Bookmark],root:Option<u64>,skip_roots:usize)->Vec<MenuItemSpec>{
    use std::collections::HashMap;
    let mut children:HashMap<Option<u64>,Vec<&Bookmark>>=HashMap::new();
    for b in bookmarks{children.entry(b.parent_id).or_default().push(b);}
    if root.is_none() && skip_roots>0 {
        if let Some(top)=children.get_mut(&None){top.drain(..skip_roots.min(top.len()));}
    }
    fn level(children:&HashMap<Option<u64>,Vec<&Bookmark>>,parent:Option<u64>,depth:usize)->Vec<MenuItemSpec>{
        let mut items=Vec::new();
        for b in children.get(&parent).into_iter().flatten(){
            let label=b.display_name.replace('&',"&&");
            if !b.is_folder{items.push(entry(&label,&format!("link-{}",b.id),true,false));}
            else if depth==6{items.push(entry(&label,&format!("level-{}",b.id),true,false));}
            else{items.push(submenu(&label,level(children,Some(b.id),depth+1)).id(&category_icon(b.category_color)));}
        }
        if items.is_empty(){items.push(entry(zsdesk_core::i18n::text("此分类为空"),"empty",false,false));}
        items.push(MenuItemSpec::Separator);
        if let Some(id)=parent{
            items.push(entry(zsdesk_core::i18n::text("收藏当前文件夹到此分类"),&format!("add-{id}"),true,false));
            items.push(entry(zsdesk_core::i18n::text("管理此分类"),&format!("edit-{id}"),true,false));
        }else{
            items.push(entry(zsdesk_core::i18n::text("收藏当前文件夹\tCtrl+D"),"add",true,false));
            items.push(entry(zsdesk_core::i18n::text("新建分类目录"),"new-folder",true,false));
            items.push(entry(zsdesk_core::i18n::text("将所有标签页保存为新分类"),"save-tabs",true,false));
            items.push(bookmark_import::menu_item());
            items.push(bookmark_import::export_item());
        }
        if children.get(&parent).is_some_and(|c|!c.is_empty()){
            items.push(entry(zsdesk_core::i18n::text("管理收藏项"),&parent.map_or_else(||"manage".into(),|id|format!("manage-{id}")),true,false));
        }
        items
    }
    level(&children,root,0)
}

impl WindowState {
    pub(super) fn renamed_bookmark_index(&self)->Option<usize>{self.rename_id.and_then(|id|self.session.bookmarks.iter().position(|b|b.id==id))}
    pub(super) fn bookmark_index(&self,slot:usize)->Option<usize>{self.bookmark_order.get(slot).copied()}
    fn row_of_bookmarks(&self)->LayoutRect{
        if self.layout.bookmarks_row.is_empty(){self.layout.nav_row}else{self.layout.bookmarks_row}
    }
    pub(super) fn bookmark_rect(&self,index:usize)->LayoutRect{
        let mut anchor=index;
        for _ in 0..self.session.bookmarks.len(){
            let Some(parent)=self.session.bookmarks.get(anchor).and_then(|b|b.parent_id)else{break;};
            let Some(i)=self.session.bookmarks.iter().position(|b|b.id==parent)else{break;};anchor=i;
        }
        self.bookmark_order.iter().position(|&i|i==anchor).and_then(|slot|self.layout.bookmarks.get(slot).copied())
            .unwrap_or_else(||{if !self.layout.bookmark_overflow.is_empty(){return self.layout.bookmark_overflow;}
                let row=self.layout.bookmarks_row;LayoutRect::new(row.x+self.s(8),row.y+self.s(2),self.s(220).min((row.width-self.s(16)).max(0)),self.s(28).min((row.height-self.s(4)).max(0)))})
    }
    pub(super) fn add_current_bookmark(&mut self) {
        let target = self.current_location().clone();
        self.add_bookmark(target.title(), target);
    }
    pub(super) fn add_dropped_bookmarks(&mut self, paths: Vec<PathBuf>) {
        let mut draft=self.session.clone();
        for path in paths {
            let location=ShellLocation::Path(path);
            if draft.bookmarks.iter().any(|b|!b.is_folder && b.parent_id.is_none() && b.target==location) { continue; }
            let id=draft.take_id();
            draft.bookmarks.push(Bookmark::link(id,location.title(),location,None));
        }
        if draft.bookmarks.len()==self.session.bookmarks.len() {
            self.show_message(zsdesk_core::i18n::text("这些项目已在收藏栏中").into());
            return;
        }
        if let Err(e)=self.commit_bookmark_draft(draft) { self.show_message(e.to_string()); }
    }

    fn commit_bookmark_draft(&mut self, mut draft: ExplorerSession) -> anyhow::Result<storage::BookmarkRemap> {
        anyhow::ensure!(self.picker.is_none(),"{}",zsdesk_core::i18n::text("请在文件管理窗口导入收藏"));
        draft.ui.show_bookmarks=true;
        let old=std::mem::replace(&mut self.session,draft);
        match self.try_save() {
            Ok(remap) => { unsafe { self.rebuild_bookmarks(); } Ok(remap) },
            Err(error) => {
                self.session=old;
                Err(anyhow::anyhow!("{}",zsdesk_core::tr_format!("保存会话失败：{e}",e=error)))
            }
        }
    }
    pub(super) fn add_bookmark(&mut self, name: String, target: ShellLocation) {
        self.add_bookmark_to(name,target,None);
    }
    fn add_bookmark_to(&mut self,name:String,target:ShellLocation,parent:Option<u64>){
        if self.session.bookmarks.iter().any(|b| !b.is_folder&&b.target == target&&b.parent_id==parent) {
            self.show_message(zsdesk_core::tr_format!("“{name}”已在收藏栏中", name=name));
            return;
        }
        let id = self.session.take_id();
        self.session.bookmarks.push(Bookmark::link(id,name,target,parent));
        self.session.ui.show_bookmarks = true;
        self.save();
        unsafe { self.rebuild_bookmarks(); }
    }
    pub(super) unsafe fn rebuild_bookmarks(&mut self) {
        self.measure_bookmarks();
        unsafe { self.resize(); }
    }
    pub(super) unsafe fn click_bookmark(&mut self,slot:usize,p:POINT,new_tab:bool){
        if !new_tab && !zsdesk_windows::theme::high_contrast() {
            if let Some(index)=self.bookmark_index(slot) {
                let b=&self.session.bookmarks[index];
                let rect=self.bookmark_rect(index);
                if !b.is_folder && b.target.as_path().is_some() && p.x<rect.x+self.s(28){
                    unsafe{self.bookmark_dropdown(Some(b.id),rect);}
                    return;
                }
            }
        }
        unsafe{self.open_bookmark(slot,new_tab);}
    }
    pub(super) unsafe fn open_bookmark(&mut self, index: usize, new_tab: bool) {
        let Some(index)=self.bookmark_index(index)else{return;};
        unsafe{self.open_bookmark_index(index,new_tab);}
    }
    unsafe fn open_bookmark_index(&mut self,index:usize,new_tab:bool){
        let Some(bookmark) = self.session.bookmarks.get(index).cloned() else { return };
        if bookmark.is_folder {
            if new_tab{unsafe{self.open_bookmark_folder_tabs(index);}}else{unsafe{self.bookmark_dropdown(Some(bookmark.id),self.bookmark_rect(index));}}return;
        }
        // A bookmark may be the .lnk itself, including a shortcut to a UNC
        // share. ShellExecute on that file starts another registered window.
        let target = match bookmark.target {
            ShellLocation::Path(path) => {
                if let Some(folder) = zsdesk_windows::shell::shortcut_folder(&path) {
                    folder
                } else if path.is_file() {
                    unsafe { open_path(self.hwnd, &path); }
                    return;
                } else {
                    ShellLocation::Path(path)
                }
            }
            location => location,
        };
        if new_tab { unsafe { self.new_tab(target); } } else { unsafe { self.open_folder(target, FolderSource::Bookmarks); } }
    }
    /// Opens every folder of a category (nested ones included) as new tabs;
    /// file links are skipped so a category never launches programs.
    pub(super) unsafe fn open_bookmark_folder_tabs(&mut self,index:usize){
        let Some(bookmark)=self.session.bookmarks.get(index).cloned().filter(|b|b.is_folder)else{return;};
        let links=self.session.bookmark_folder_links(bookmark.id);
        let (send,result)=std::sync::mpsc::sync_channel(1);
        let cancel=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop=cancel.clone();
        let worker=std::thread::Builder::new().name("zsdesk-bookmark-folders".into()).spawn(move || {
            use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let mut targets=Vec::new();
            for link in links {
                if stop.load(std::sync::atomic::Ordering::Acquire) { break; }
                if link.as_path().is_none_or(|path|path.is_dir()) {
                    targets.push(link);
                } else if initialized {
                    if let Some(folder) = link.as_path().and_then(zsdesk_windows::shell::shortcut_folder) {
                        targets.push(folder);
                    }
                }
            }
            if initialized { unsafe { CoUninitialize(); } }
            let _=send.send(targets);
        });
        if let Err(e)=worker { self.show_message(e.to_string());return; }
        self.bookmark_job=Some(FolderJob { source:self.browser_source,tab:self.session.active_tab().id,
            epoch:self.navigation_epoch,result,cancel });
        unsafe{SetTimer(Some(self.hwnd),FOLDER_TIMER,60,None);}
    }

    pub(super) fn poll_bookmark_job(&mut self) {
        let Some(job)=self.bookmark_job.take() else {return;};
        let current=job.source==self.browser_source && job.tab==self.session.active_tab().id
            && job.epoch==self.navigation_epoch && !self.destroyed;
        let result=job.result.try_recv();
        if current && matches!(result,Err(std::sync::mpsc::TryRecvError::Empty)) {
            self.bookmark_job=Some(job);return;
        }
        let _=unsafe{KillTimer(Some(self.hwnd),FOLDER_TIMER)};
        if !current {return;}
        let Ok(targets)=result else {self.show_message(zsdesk_core::i18n::text("无法读取收藏分类").into());return;};
        if targets.is_empty() {self.show_message(zsdesk_core::i18n::text("没有可打开的文件夹").into());return;}
        unsafe {self.capture_active();}
        let first=self.session.tabs.len();
        for target in targets {
            let id=self.session.take_id();
            self.session.tabs.push(ExplorerTab::new(id,target));
        }
        self.session.active_tab=first;
        unsafe {self.rebuild_tabs();self.navigate_current();}
    }

    /// Keeps the open tabs for later: into an existing category or a new one.
    pub(super) unsafe fn save_tabs_to_category(&mut self,folder:Option<u64>){
        unsafe{self.capture_active();}
        let mut draft=self.session.clone();
        let mut tabs:Vec<_>=draft.tabs.iter().map(|tab|tab.current().clone()).collect();
        if self.has_other_pane_tabs() {
            let other=draft.secondary_pane.tabs.iter().map(|tab|tab.current().clone());
            if self.active_pane_right {tabs.splice(0..0,other);} else {tabs.extend(other);}
        }
        let name=zsdesk_core::tr_format!("标签页 {}", chrono_like_now());
        let before=draft.bookmarks.len();
        let id=draft.save_tabs_to_bookmarks(folder,&name,None,&tabs);
        let added=draft.bookmarks[before..].iter().filter(|b|!b.is_folder).count();
        let skipped=tabs.len()-added;
        if added==0 {
            self.show_message(zsdesk_core::tr_format!("新增 {} 个收藏，跳过 {} 个重复项或搜索页",added,skipped));
            return;
        }
        let remap=match self.commit_bookmark_draft(draft) {
            Ok(map)=>map,Err(e)=>{self.show_message(e.to_string());return;}
        };
        let saved_id=remap.get(&id).copied().unwrap_or(id);
        self.show_message(zsdesk_core::tr_format!("新增 {} 个收藏，跳过 {} 个重复项或搜索页",added,skipped));
        if folder.is_none() {
            if let Some(index)=self.session.bookmarks.iter().position(|b|b.id==saved_id && b.is_folder) {
                unsafe{self.start_bookmark_rename(index);}
            }
        }
    }
    pub(super) unsafe fn bookmark_double_click(&mut self,slot:usize)->bool{
        self.bookmark_index(slot).is_some_and(|i|self.session.bookmarks[i].is_folder)
    }
    pub(super) unsafe fn bookmark_menu(&mut self, index: usize) {
        let Some(index)=self.bookmark_index(index)else{return;};unsafe{self.bookmark_menu_index(index);}
    }
    pub(super) fn set_category_color(&mut self,id:u64,color:BookmarkColor){
        let mut draft=self.session.clone();
        let Some(item)=draft.bookmarks.iter_mut().find(|b|b.id==id && (b.is_folder||b.target.as_path().is_some()))else{return;};
        if item.category_color==color{return;}
        item.category_color=color;
        match self.commit_bookmark_draft(draft){
            Ok(_)=>{self.publish_input_preferences(); self.invalidate_rect(self.row_of_bookmarks());}
            Err(e)=>self.show_message(e.to_string()),
        }
    }
    unsafe fn bookmark_menu_index(&mut self,index:usize){
        let Some(bookmark)=self.session.bookmarks.get(index).cloned()else{return;};
        let siblings:Vec<_>=self.session.bookmarks.iter().filter(|b|b.parent_id==bookmark.parent_id).map(|b|b.id).collect();
        let position=siblings.iter().position(|id|*id==bookmark.id).unwrap_or(0);
        let mut destinations=vec![entry(zsdesk_core::i18n::text("收藏栏根目录"),"move-root",bookmark.parent_id.is_some(),false)];
        destinations.extend(self.session.bookmarks.iter().filter(|b|b.is_folder&&b.id!=bookmark.id).map(|b|
            entry(&b.display_name.replace('&',"&&"),&format!("move-{}",b.id),bookmark.parent_id!=Some(b.id)&&self.session.can_move_bookmark_to(bookmark.id,Some(b.id)),false)));
        let mut spec = menu(vec![
            entry(zsdesk_core::i18n::text("打开"), "open", true, false),
            entry(if bookmark.is_folder{zsdesk_core::i18n::text("打开分类中的全部文件夹")}else{zsdesk_core::i18n::text("在新标签页中打开")}, "open-tab", true, false),
            entry(zsdesk_core::i18n::text("收藏当前文件夹到此分类"),"add-here",bookmark.is_folder,false),
            entry(zsdesk_core::i18n::text("将所有标签页保存到此分类"),"save-tabs-here",bookmark.is_folder,false),
            entry(zsdesk_core::i18n::text("新建分类目录"),"new-folder",true,false),
            MenuItemSpec::Separator,
            entry(zsdesk_core::i18n::text("重命名"), "rename", true, false),
            entry(zsdesk_core::i18n::text("向左移动"), "left", position > 0, false),
            entry(zsdesk_core::i18n::text("向右移动"), "right", position+1<siblings.len(), false),
            submenu(zsdesk_core::i18n::text("移动到分类"),destinations),
            MenuItemSpec::Separator,
            entry(if bookmark.is_folder{zsdesk_core::i18n::text("移除分类并保留其中收藏")}else{zsdesk_core::i18n::text("从收藏栏移除")}, "remove", true, false),
            entry(zsdesk_core::i18n::text("删除分类及其中的收藏…"), "remove-subtree", bookmark.is_folder, false),
        ]);
        if (bookmark.is_folder||bookmark.target.as_path().is_some()) && self.picker.is_none(){
            spec.items.insert(2,category_colors(bookmark.category_color));
        }
        match input::popup(self.hwnd, &spec, None).as_deref() {
            Some(action) if action.starts_with("bookmark-color-")=>{
                if let Some(color)=action.strip_prefix("bookmark-color-").and_then(BookmarkColor::from_key){
                    self.set_category_color(bookmark.id,color);
                }
            }
            Some("open") => unsafe { self.open_bookmark_index(index, false) },
            Some("open-tab") if bookmark.is_folder => unsafe { self.open_bookmark_folder_tabs(index) },
            Some("open-tab") => unsafe { self.open_bookmark_index(index, true) },
            Some("save-tabs-here")=>unsafe{self.save_tabs_to_category(Some(bookmark.id));},
            Some("add-here")=>{let target=self.current_location().clone();self.add_bookmark_to(target.title(),target,Some(bookmark.id));},
            Some("new-folder")=>unsafe{self.new_bookmark_folder(if bookmark.is_folder{Some(bookmark.id)}else{bookmark.parent_id});},
            Some("rename") => unsafe { self.start_bookmark_rename(index) },
            Some("left") if position>0=>self.move_bookmark_to(bookmark.id,bookmark.parent_id,Some(siblings[position-1])),
            Some("right") if position+1<siblings.len()=>self.move_bookmark_to(bookmark.id,bookmark.parent_id,siblings.get(position+2).copied()),
            Some("move-root")=>self.move_bookmark_to(bookmark.id,None,None),
            Some("remove") => { self.session.remove_bookmark(bookmark.id); self.save(); unsafe { self.rebuild_bookmarks(); } },
            Some("remove-subtree") if bookmark.is_folder => {
                let text=wide(&zsdesk_core::tr_format!("删除分类“{}”及其中的收藏和子分类？\n\n实际文件和文件夹不会被删除。", bookmark.display_name));
                if unsafe{MessageBoxW(Some(self.hwnd),PCWSTR(text.as_ptr()),windows::core::PCWSTR(zsdesk_core::i18n::wide("删除收藏分类").as_ptr()),MB_OKCANCEL|MB_ICONQUESTION)}==IDOK {
                    self.session.remove_bookmark_subtree(bookmark.id);self.save();unsafe{self.rebuild_bookmarks();}
                }
            },
            Some(action)=>if let Some(parent)=action.strip_prefix("move-").and_then(|id|id.parse().ok()){self.move_bookmark_to(bookmark.id,Some(parent),None);},
            _ => {}
        }
    }
    unsafe fn bookmark_dropdown(&mut self,mut root:Option<u64>,anchor:LayoutRect){
        loop {
            let action=if zsdesk_windows::theme::high_contrast(){
                let skip=if root.is_none(){self.layout.bookmarks.len()}else{0};
                let mut spec=menu(dropdown_items(&self.session.bookmarks,root,skip));
                local_keys::update_menu(&mut spec,&self.session.ui.local_shortcuts);
                input::popup(self.hwnd,&spec,Some(anchor))
            }else{
                self.track_bookmark_dropdown(root,anchor)
            };
            let Some(action)=action else{return;};
            let parse=|prefix:&str|action.strip_prefix(prefix).and_then(|n|n.parse::<u64>().ok());
            if let Some(id)=parse("level-"){root=Some(id);continue;}
            if action=="manage" || parse("manage-").is_some(){
                let parent=parse("manage-");
                let items=self.session.bookmarks.iter().filter(|b|b.parent_id==parent).map(|b|
                    entry(&b.display_name.replace('&',"&&"),&b.id.to_string(),true,false)).collect();
                if let Some(id)=input::popup(self.hwnd,&menu(items),Some(anchor)).and_then(|n|n.parse::<u64>().ok()){
                    if let Some(i)=self.session.bookmarks.iter().position(|b|b.id==id){unsafe{self.bookmark_menu_index(i);}}
                }
            }else if let Some(id)=parse("link-"){
                if let Some(i)=self.session.bookmarks.iter().position(|b|b.id==id&&!b.is_folder){unsafe{self.open_bookmark_index(i,false);}}
            }else if let Some(id)=parse("edit-"){
                if let Some(i)=self.session.bookmarks.iter().position(|b|b.id==id){unsafe{self.bookmark_menu_index(i);}}
            }else if let Some(id)=parse("add-"){
                if self.session.bookmarks.iter().any(|b|b.id==id&&b.is_folder){
                    let target=self.current_location().clone();self.add_bookmark_to(target.title(),target,Some(id));
                }
            }else{match action.as_str(){
                "import-html"=>self.import_bookmarks(),
                "export-html"=>self.export_bookmarks(),
                "add"=>self.add_current_bookmark(),"new-folder"=>unsafe{self.new_bookmark_folder(None)},
                "save-tabs"=>unsafe{self.save_tabs_to_category(None)},_=>{}
            }}
            return;
        }
    }
    pub(super) unsafe fn bookmarks_overflow(&mut self) {
        unsafe{self.bookmark_dropdown(None,self.layout.bookmark_overflow);}
    }
    pub(super) unsafe fn bookmarks_bar_menu(&mut self) {
        let spec = menu(vec![
            entry(&local_keys::hint(zsdesk_core::i18n::text("收藏当前文件夹\tCtrl+D"),&self.session.ui.local_shortcuts), "add", true, false),
            entry(zsdesk_core::i18n::text("新建分类目录"),"new-folder",true,false),
            entry(zsdesk_core::i18n::text("将所有标签页保存为新分类"),"save-tabs",true,false),
            bookmark_import::menu_item(),
            bookmark_import::export_item(),
            MenuItemSpec::Separator,
            entry(zsdesk_core::i18n::text("显示收藏栏"), "toggle", true, self.session.ui.show_bookmarks),
        ]);
        match input::popup(self.hwnd, &spec, None).as_deref() {
            Some("add") => self.add_current_bookmark(),
            Some("new-folder")=>unsafe{self.new_bookmark_folder(None);},
            Some("import-html")=>self.import_bookmarks(),
            Some("export-html")=>self.export_bookmarks(),
            Some("save-tabs")=>unsafe{self.save_tabs_to_category(None);},
            Some("toggle") => { self.session.ui.show_bookmarks = !self.session.ui.show_bookmarks; self.save(); unsafe { self.rebuild_bookmarks(); } }
            _ => {}
        }
    }
    unsafe fn new_bookmark_folder(&mut self,parent:Option<u64>){
        unsafe{self.commit_bookmark_rename();}
        let mut draft=self.session.clone();
        let id=draft.take_id();
        let mut name=zsdesk_core::i18n::text("新建分类").to_string();
        let mut number=2;
        while draft.bookmarks.iter().any(|b|b.parent_id==parent&&b.display_name==name) {
            name=zsdesk_core::tr_format!("新建分类 {number}", number=number);
            number+=1;
        }
        draft.bookmarks.push(Bookmark::folder(id,name,parent));
        if let Some(parent)=parent {
            if let Some(folder)=draft.bookmarks.iter_mut().find(|b|b.id==parent){folder.collapsed=false;}
        }
        let remap=match self.commit_bookmark_draft(draft) {
            Ok(map)=>map,Err(e)=>{self.show_message(e.to_string());return;}
        };
        let saved_id=remap.get(&id).copied().unwrap_or(id);
        if let Some(index)=self.session.bookmarks.iter().position(|b|b.id==saved_id && b.is_folder) {
            unsafe{self.start_bookmark_rename(index);}
        }
    }
    unsafe fn start_bookmark_rename(&mut self, index: usize) {
        unsafe { self.commit_bookmark_rename(); }
        let Some(bookmark) = self.session.bookmarks.get(index) else { return };
        let rect = self.bookmark_rect(index);
        self.rename_hwnd = unsafe { child(self.hwnd, "EDIT", &bookmark.display_name, ID_BOOKMARK_RENAME, ES_AUTOHSCROLL as u32, true) }.unwrap_or_default();
        self.rename_id = Some(bookmark.id);
        // Borderless EDIT inside the rounded text box painted by the chrome.
        let line = self.edit_line_height();
        let pad = self.s(8);
        let width = if self.layout.bookmarks_vertical { rect.width } else { rect.width.max(self.s(140)) };
        let r = LayoutRect::new(rect.x + pad, rect.y + (rect.height - line) / 2, (width - pad * 2).max(1), line);
        unsafe {
            move_control(self.rename_hwnd, r);
            SendMessageW(self.rename_hwnd, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            if !SetWindowSubclass(self.rename_hwnd, Some(edit_proc), ID_BOOKMARK_RENAME, self.hwnd.0 as usize).as_bool() { self.cancel_rename(); return; }
            SendMessageW(self.rename_hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let _ = SetFocus(Some(self.rename_hwnd));
        }
        self.invalidate_rect(self.row_of_bookmarks());
    }
    pub(super) unsafe fn commit_bookmark_rename(&mut self) {
        let Some(id) = self.rename_id.take() else { return };
        let text = window_text(self.rename_hwnd);
        let _ = unsafe { DestroyWindow(self.rename_hwnd) };
        self.rename_hwnd = HWND::default();
        if !text.trim().is_empty() {
            if let Some(b) = self.session.bookmarks.iter_mut().find(|b|b.id==id) { b.display_name = text.trim().into(); self.save(); }
        }
        unsafe { self.rebuild_bookmarks(); }
    }
    pub(super) unsafe fn cancel_rename(&mut self) {
        self.rename_id = None;
        if !self.rename_hwnd.0.is_null() { let _ = unsafe { DestroyWindow(self.rename_hwnd) }; self.rename_hwnd = HWND::default(); }
        self.invalidate_rect(self.row_of_bookmarks());
    }
    pub(super) fn move_bookmark_to(&mut self,id:u64,parent:Option<u64>,before:Option<u64>){
        if self.session.move_bookmark_to(id,parent,before){
            if let Some(parent)=parent{if let Some(folder)=self.session.bookmarks.iter_mut().find(|b|b.id==parent){folder.collapsed=false;}}
            self.save();unsafe{self.rebuild_bookmarks();}
        }
    }
    pub(super) fn finish_bookmark_drag(&mut self,id:u64,point:POINT){
        match self.layout.hit(point.x,point.y){
            Hit::Bookmark(slot)=>{
                let Some(index)=self.bookmark_index(slot)else{return;};let item=self.session.bookmarks[index].clone();
                if item.id==id{return;}
                let rect=self.layout.bookmarks[slot];
                let (at,start,length)=if self.layout.bookmarks_vertical{(point.y,rect.y,rect.height)}else{(point.x,rect.x,rect.width)};
                if item.is_folder&&at>=start+length/4&&at<start+length-length/4{
                    self.move_bookmark_to(id,Some(item.id),None);
                }else{
                    let before=if at<start+length/2{Some(item.id)}else{
                        self.session.bookmarks.iter().skip(index+1).find(|b|b.parent_id==item.parent_id&&b.id!=id).map(|b|b.id)
                    };self.move_bookmark_to(id,item.parent_id,before);
                }
            },
            Hit::BookmarksBar|Hit::BookmarkOverflow=>self.move_bookmark_to(id,None,None),
            _=>{},
        }
    }
}

#[cfg(test)]
mod dropdown_tests{
    use super::*;
    #[test]
    fn a_drop_is_accepted_or_rejected_as_a_whole() {
        assert!(!valid_drop_count(0));
        assert!(valid_drop_count(1) && valid_drop_count(32));
        assert!(!valid_drop_count(33));
    }
    #[test]
    fn failed_draft_does_not_replace_the_current_bookmarks() {
        let file=std::env::temp_dir().join(format!("zsdesk-bad-draft-{}.json",std::process::id()));
        let mut handle=std::fs::File::create_new(&file).unwrap();
        std::io::Write::write_all(&mut handle,b"invalid").unwrap();
        drop(handle);
        let mut state=WindowState::new(ExplorerSession::default(),file.clone(),None,false);
        let before=state.session.clone();
        let mut draft=before.clone();
        draft.bookmarks.push(Bookmark::folder(7,"later".into(),None));
        assert!(state.commit_bookmark_draft(draft).is_err());
        assert_eq!(state.session,before);
        assert_eq!(std::fs::read(&file).unwrap(),b"invalid");
        std::fs::remove_file(file).unwrap();
    }
    #[test]
    fn dropdown_keeps_order_real_ids_and_collapsed_children(){
        let mut folder=Bookmark::folder(15,"A&B".into(),None);folder.collapsed=true;folder.category_color=BookmarkColor::Blue;
        let bookmarks=vec![folder,Bookmark::folder(27,"内部".into(),Some(15)),Bookmark::link(90,"file".into(),ShellLocation::ThisPc,Some(27)),Bookmark::link(42,"同名".into(),ShellLocation::ThisPc,None)];
        let items=dropdown_items(&bookmarks,None,0);
        let MenuItemSpec::Submenu{id,label,menu,..}=&items[0]else{panic!("category")};assert_eq!(label,"A&&B");assert_eq!(id.as_deref(),Some("bookmark-category-blue"));
        let MenuItemSpec::Submenu{id:inner_id,menu:inner,..}=&menu.items[0]else{panic!("nested category")};
        assert_eq!(inner_id.as_deref(),Some("bookmark-category-yellow"));
        assert!(matches!(&inner.items[0],MenuItemSpec::Command{command:zsdesk_ui::menus::UiCommand::Custom{id,..},..} if id=="link-90"));
        assert!(matches!(&items[1],MenuItemSpec::Command{command:zsdesk_ui::menus::UiCommand::Custom{id,..},..} if id=="link-42"));
        assert!(matches!(&dropdown_items(&[],None,0)[0],MenuItemSpec::Command{enabled:false,..}));
        let overflow=dropdown_items(&bookmarks,None,1);
        assert!(matches!(&overflow[0],MenuItemSpec::Command{command:zsdesk_ui::menus::UiCommand::Custom{id,..},..} if id=="link-42"));
        let MenuItemSpec::Submenu{menu:colors,..}=category_colors(BookmarkColor::Blue)else{panic!()};
        assert_eq!(colors.items.len(),9);
        assert_eq!(colors.items.iter().filter(|i|matches!(i,MenuItemSpec::Command{checked:true,..})).count(),1);
    }
}
