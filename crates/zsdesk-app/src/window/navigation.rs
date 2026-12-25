use super::*;

fn folder_tab(tabs:&[ExplorerTab],active:usize,location:&ShellLocation)->Option<usize>{
    let same=|tab:&ExplorerTab|shell_registration::same_location(tab.current(),location);
    if tabs.get(active).is_some_and(same){Some(active)}else{tabs.iter().position(same)}
}
fn least_recent_tab(tabs:&[ExplorerTab],active:usize,recent:&[u64],protected:[Option<u64>;3])->Option<usize>{
    if tabs.iter().filter(|t|!t.locked).count()<10{return None;}
    tabs.iter().enumerate().filter(|(i,t)|*i!=active&&!t.locked&&!protected.contains(&Some(t.id)))
        .min_by_key(|(_,t)|recent.iter().position(|id|*id==t.id)).map(|(index,_)|index)
}

#[cfg(test)]
#[test]
fn reuse_matches_full_location_and_limit_preserves_live_and_locked_tabs(){
    let mut tabs:Vec<_>=(0..11).map(|id|ExplorerTab::new(id,ShellLocation::Path(format!(r"C:\{id}\same").into()))).collect();
    assert_eq!(folder_tab(&tabs,0,&ShellLocation::Path(r"c:\2\SAME".into())),Some(2));
    assert_eq!(folder_tab(&tabs,0,&ShellLocation::Path(r"D:\2\same".into())),None);
    tabs[0].locked=true;
    assert_eq!(least_recent_tab(&tabs[..10],1,&[],[None;3]),None);
    assert_eq!(least_recent_tab(&tabs,1,&[2,3],[Some(4),Some(5),Some(6)]),Some(7));
}

#[derive(Clone)]
pub(super) struct NavigationRequest {
    pub tab:ExplorerTab,
    pub(super) selection: Vec<std::ffi::OsString>,
    /// Started by clicking the navigation tree: the tree already shows the
    /// user's choice and is left alone when the folder opens.
    pub from_tree:bool,
}
impl NavigationRequest {
    pub(super) fn new(tab: ExplorerTab) -> Self {
        Self { tab, from_tree: false, selection: Vec::new() }
    }
    fn take_selection(&mut self, active: u64, actual: &ShellLocation, superseded: bool) -> Vec<std::ffi::OsString> {
        if superseded || self.tab.id != active || !shell_registration::same_location(self.tab.current(), actual) {
            return Vec::new();
        }
        std::mem::take(&mut self.selection)
    }
}

/// Keep the parent and exact leaf together until the target view has settled.
pub(super) fn reveal_result_request(path: &std::path::Path) -> Option<crate::instance::OpenRequest> {
    if !path.is_absolute() { return None; }
    Some(crate::instance::OpenRequest {
        location: ShellLocation::Path(path.parent()?.to_path_buf()),
        selection: Some(path.file_name()?.to_os_string()),
        selections: Vec::new(),
    })
}

#[test]
fn search_reveal_keeps_the_precise_parent_for_files_directories_and_links() {
    for text in [r"C:\甲\同名.txt", r"C:\乙\同名.txt", r"\\server\share\项目 1", r"C:\链接\文档.lnk"] {
        let path = std::path::Path::new(text);
        let request = reveal_result_request(path).unwrap();
        assert_eq!(request.location.as_path().unwrap().join(request.selection.unwrap()), path);
    }
    for value in [r"C:\", r"\\server\share", "relative"] {
        assert!(reveal_result_request(std::path::Path::new(value)).is_none());
    }
}

const OPEN_LIMIT: usize = 32;

impl crate::instance::OpenRequest {
    fn names(&self) -> &[std::ffi::OsString] {
        if self.selections.is_empty() { self.selection.as_slice() } else { &self.selections }
    }

    // A command-line --select and a Shell packet can describe the same open.
    // Compare adjacent requests only. A -> B -> A must still finish at A.
    fn repeats(&self, other: &Self) -> bool {
        shell_registration::same_location(&self.location, &other.location) && self.names() == other.names()
    }
}

pub(super) fn accept_open(hwnd: HWND, request: crate::instance::OpenRequest) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Slot;
    if ptr.is_null() { return LRESULT(0); }
    let Ok(mut slot) = (unsafe { &*ptr }).try_borrow_mut() else {
        return LRESULT(crate::instance::OPEN_BUSY as isize);
    };
    let Some(state) = slot.as_mut() else { return LRESULT(0); };
    LRESULT(state.enqueue_open(request, || unsafe {
        PostMessageW(Some(hwnd), WM_OPEN_REQUEST, WPARAM(0), LPARAM(0)).is_ok()
    }) as isize)
}

fn leaves_results(role:BrowserRole,pending_search:bool,target:&ShellLocation)->bool{
    !matches!(target,ShellLocation::Search{..})&&(role==BrowserRole::Results||pending_search)
}

// Opening Network can leave ExplorerBrowser waiting for a provider indefinitely.
// Recognize the namespace by its parsing identity, not its localized title.
fn network_destination(location: &ShellLocation) -> bool {
    match location {
        ShellLocation::Shell { parsing_name, .. } => {
            let name = parsing_name.get(..6).filter(|p| p.eq_ignore_ascii_case("shell:"))
                .map_or(parsing_name.as_str(), |_| &parsing_name[6..]);
            let head = name.split(['\\','/']).next().unwrap_or_default();
            head.eq_ignore_ascii_case("NetworkPlacesFolder")
                || head.eq_ignore_ascii_case("::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}")
                || name.starts_with(r"\\") || has_prefix(name,"smb://")
        }
        ShellLocation::Path(path) => {
            use std::path::{Component,Prefix};
            match path.components().next() {
                Some(Component::Prefix(prefix)) => match prefix.kind() {
                    Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        // Only ask for the drive type; never probe a share or a file.
                        let root=[letter as u16,58,92,0];
                        unsafe {windows::Win32::Storage::FileSystem::GetDriveTypeW(PCWSTR(root.as_ptr()))==4}
                    }
                    _ => false,
                },
                // Some namespace providers return a bare server as a path
                // rather than a Shell item. It has no UNC share component yet.
                _ => path.as_os_str().as_encoded_bytes().starts_with(b"\\\\"),
            }
        }
        _ => false,
    }
}

fn supersedes_network(pending: Option<&NavigationRequest>, target: &ShellLocation) -> bool {
    pending.is_some_and(|p| !shell_registration::same_location(p.tab.current(),target)
        && network_destination(p.tab.current()))
}

impl WindowState {
    pub(super) fn navigation_tree_options(&self)->zsdesk_windows::shell::NamespaceTreeOptions {
        zsdesk_windows::shell::NamespaceTreeOptions{show_libraries:self.session.ui.navigation_show_libraries,show_recycle_bin:self.session.ui.navigation_show_recycle_bin,
            show_network:self.session.ui.navigation_show_network,expand_this_pc:self.session.ui.navigation_expand_this_pc,
            spacing:self.session.ui.navigation_spacing,style:self.session.ui.navigation_style}
    }
    pub(super) fn rebuild_navigation_tree(&mut self) {
        // An outstanding Shell menu or enumeration can keep an unadvised
        // control alive. It must not intercept input meant for its successor.
        let _ = unsafe { KillTimer(Some(self.hwnd),TIMER_NAV_TREE) };
        super::navigation_menu::cancel(self.hwnd);
        if let Some(old)=self.tree.take(){old.set_visible(false);}
        if !self.session.ui.show_tree {self.relayout();self.position_children();return;}
        match unsafe{NamespaceTreeHost::create_with_options(self.hwnd,win_rect(self.layout.tree),self.current_location(),self.navigation_tree_options())} {
            Ok(tree)=>{
                super::navigation_menu::attach(self.hwnd,&tree,&self.config_path);
                self.tree=Some(tree);self.theme_children();self.relayout();self.position_children();
            },
            Err(error)=>self.show_message(zsdesk_core::tr_format!("无法更新导航窗格：{error}", error=error)),
        }
    }
    pub(super) fn navigation_auto_expand(&self)->bool {
        self.session.ui.navigation_auto_expand.unwrap_or_else(NamespaceTreeHost::system_auto_expand)
    }
    pub(super) fn can_confirm_forwarded_open(&self) -> bool {
        !self.destroyed && !self.session_ending && self.picker.is_none() && self.browser.is_some()
            && self.pending.is_none() && self.queued.is_none() && self.open_inbox.is_empty()
            && self.open_requests.is_empty() && self.shown_tab == Some(self.session.active_tab().id)
    }
    // Use the same exact destination check for normal verification and for
    // an accepted close that arrives before the next forwarding poll.
    pub(super) fn confirms_forwarded_open(&self, tag:usize, bytes:&[u8])->bool {
        if !self.can_confirm_forwarded_open(){return false;}
        match (tag,self.current_location()) {
            (crate::reveal::VERIFY_THIS_PC,ShellLocation::ThisPc)=>bytes.is_empty(),
            (crate::reveal::VERIFY_RECYCLE_BIN,ShellLocation::Shell{parsing_name,..})=>
                bytes.is_empty()&&zsdesk_windows::shell::is_recycle_bin_name(parsing_name),
            (crate::reveal::VERIFY_TAG,location)=>{
                let Some((folder,names))=crate::reveal::decode(bytes)else{return false;};
                if !location.as_path().is_some_and(|path|crate::explorer_forwarder::same_path(path,&folder)){return false;}
                if names.is_empty(){return true;}
                let selected=self.browser.as_ref().map(|browser|browser.selection_paths_limit(names.len() as u32+1)).unwrap_or_default();
                selected.len()==names.len()&&names.iter().all(|name|selected.iter().any(|path|
                    crate::explorer_forwarder::same_path(std::path::Path::new(path),&folder.join(name))))
                    && (names.len()!=1 || self.browser.as_ref().is_some_and(|b|b.focused_selection_visible()!=Some(false)))
            }
            _=>false,
        }
    }
    fn enqueue_open(&mut self, request: crate::instance::OpenRequest, notify: impl FnOnce() -> bool) -> bool {
        let waiting = self.open_inbox.len() + self.open_requests.len() + self.other_pane.open_requests.len();
        if self.destroyed || self.session_ending || self.picker.is_some() { return false; }
        if self.open_inbox.back().is_some_and(|last| last.repeats(&request)) { return true; }
        if waiting >= OPEN_LIMIT { return false; }
        self.open_inbox.push_back(request);
        if notify() { return true; }
        self.open_inbox.pop_back();
        false
    }
    pub(super) unsafe fn open_requested(&mut self,request:crate::instance::OpenRequest){
        self.activate_existing_folder_pane(&request.location);
        let interrupt=supersedes_network(self.pending.as_ref(),&request.location);
        if let Some(pending) = self.pending.as_mut().filter(|_|!interrupt) {
            if self.open_requests.back().is_some_and(|last| last.repeats(&request)) { return; }
            // A late /select can refine the initial folder while it is still
            // navigating. Never attach it to a superseded tab or another pane.
            if self.queued.is_none() && self.open_requests.is_empty()
                && pending.tab.id == self.session.active_tab().id
                && shell_registration::same_location(pending.tab.current(), &request.location)
                && (pending.selection.is_empty() || pending.selection == request.names())
            {
                if pending.selection.is_empty() { pending.selection.extend_from_slice(request.names()); }
                return;
            }
            if self.open_requests.len() < OPEN_LIMIT { self.open_requests.push_back(request); }
            else { self.show_message(zsdesk_core::i18n::text("打开请求过多，请稍后重试").into()); }
            return;
        }
        let index=self.session.tabs.iter().position(|t|shell_registration::same_location(t.current(),&request.location));
        if index==Some(self.session.active_tab){
            let names=if request.selections.is_empty(){request.selection.into_iter().collect()}else{request.selections};
            if interrupt || self.shown_tab!=Some(self.session.active_tab().id) {
                let mut next=NavigationRequest::new(self.session.active_tab().clone());
                next.selection=names;
                unsafe{self.request_navigation(next);}
                return;
            }
            if !names.is_empty() && self.pending_reveal_names().as_ref() != Some(&names) {
                self.defer_selection(names,false);
            }
            return;
        }
        self.end_address_edit();
        unsafe { self.capture_active(); }
        self.session.active_tab = match index {
            Some(index) => index,
            None => {
                let id = self.session.take_id();
                self.make_tab_room();
                self.session.tabs.push(ExplorerTab::new(id, request.location));
                self.session.tabs.len() - 1
            }
        };
        let mut navigation = NavigationRequest::new(self.session.active_tab().clone());
        navigation.selection = if request.selections.is_empty() {
            request.selection.into_iter().collect()
        } else { request.selections };
        unsafe { self.rebuild_tabs(); self.request_navigation(navigation); }
    }
    unsafe fn drain_open_requests(&mut self) {
        // Opening the already-active folder starts no navigation and produces
        // no completion event. Dispatch every waiting request; open_requested
        // requeues it in its destination pane if that pane is still navigating.
        let waiting=std::mem::take(&mut self.open_requests);
        for request in waiting {unsafe{self.open_requested(request);}}
    }
    pub(super) unsafe fn capture_active(&mut self) {
        if self.pending.is_some() {return;}
        if self.name_drag.is_some(){self.finish_name_width();}
        let Some(id)=self.shown_tab else {return;};
        // A transient save/open picker does not persist the caller's views.
        if self.picker.is_some(){return;}
        let mut snapshot=self.browser.as_ref().and_then(|b|unsafe {b.capture_view()});
        if !self.background_pane{if let Some(view)=snapshot.as_mut(){self.columns.preserve_tab_view(view);}}
        if let Some(view)=snapshot.as_ref(){self.remember_columns(id,view);}
        if let Some(tab)=self.session.tabs.iter_mut().find(|t|t.id==id) {tab.view=snapshot;}
    }
    pub(super) unsafe fn request_navigation(&mut self,request:NavigationRequest) {
        if self.name_drag.is_some(){self.finish_name_width();}
        if !self.background_pane{let _=unsafe{KillTimer(Some(self.hwnd),TIMER_NAV_TREE)};}
        self.selected_color=None;
        self.media.cancel();
        if self.folder_filter.as_ref().is_some_and(|f|f.source==self.browser_source){self.folder_filter=None;}
        self.deferred_selection=None;
        self.navigation_epoch=self.navigation_epoch.wrapping_add(1);
        zsdesk_windows::shell::file_transfer::clear_origin(self.view_hwnd);
        self.folder_sizes.cancel();
        if !self.background_pane {self.end_address_edit();}
        let leaving_results=leaves_results(self.browser_role,self.pending.as_ref().is_some_and(|p|matches!(p.tab.current(),ShellLocation::Search{..})),request.tab.current());
        let interrupt_network=supersedes_network(self.pending.as_ref(),request.tab.current());
        if self.pending.is_some()&&!leaving_results&&!interrupt_network {self.queued=Some(request);return;}
        if leaving_results || interrupt_network || self.browser.is_none() {
            // ResultsFolder can retain NAVIGATEONCE and a pending FillFromObject
            // completion. Retire its event source instead of waiting for it.
            self.pending=None;self.queued=None;
            // A new source ID isolates all late success/failure callbacks
            // from the abandoned network view, including in a split window.
            if interrupt_network { self.shown_tab=None; }
            self.cancel_fast_search();
            let _=unsafe{KillTimer(Some(self.hwnd),TIMER_SEARCH)};
            if let Err(error)=self.reset_browser_host(){self.show_message(zsdesk_core::tr_format!("无法打开文件夹：{error}", error=error));return;}
        }
        if !self.session.tabs.iter().any(|t|t.id==request.tab.id) {return;}
        self.bin_contents = BinContents::default();
        let target=request.tab.current().clone();
        if !self.background_pane{self.columns.release_middle();self.columns.preview_file=None;}
        self.pending=Some(request);
        self.publish_listary_folder();
        // Invalidate the old query before clearing/replacing its native view.
        self.cancel_fast_search();
        let global=matches!(&target,ShellLocation::Search{..});
        let recycle=matches!(&target,ShellLocation::Shell{parsing_name,..} if zsdesk_windows::shell::is_recycle_bin_name(parsing_name));
        // Reuse the themed container for ordinary navigation out of the bin.
        // DefView replaces its contents. A new visible ExplorerBrowser would
        // paint its default white surface before the dark palette is installed.
        if global && matches!(self.browser_role,BrowserRole::Ordinary|BrowserRole::RecycleBin){
            if let Err(error)=self.reset_browser_host(){self.show_message(zsdesk_core::tr_format!("无法创建搜索结果视图：{error}", error=error));unsafe{self.navigation_failed();}return;}
        }
        if let Some(browser) = &self.browser { browser.use_list_renderer(size_units::needs_list(&self.session.ui)); }
        self.browser_role=if global{BrowserRole::Results}else if recycle{BrowserRole::RecycleBin}else{BrowserRole::Ordinary};
        if global { if let Some(browser)=&self.browser {
            let saved=&self.session.ui.columns;
            browser.set_results_columns(saved.search_results.clone(),saved.search_results_dpi);
        } }
        let result=self.browser.as_ref().map(|b|unsafe {b.navigate(&target)});
        match result {
            Some(Ok(())) => {}
            Some(Err(error)) => { unsafe {self.navigation_error(Some(error));} return; }
            None => { unsafe {self.navigation_failed();} return; }
        }
        unsafe {self.update_address();}
    }
    pub(super) unsafe fn navigate_current(&mut self) {
        let request=NavigationRequest::new(self.session.active_tab().clone());
        unsafe {self.request_navigation(request);}
    }
    pub(super) unsafe fn navigate_to(&mut self,location:ShellLocation) {
        unsafe {self.navigate_active(location,false);}
    }
    /// Only an explicit folder invocation consults this preference. Up, history,
    /// typed addresses, parent breadcrumbs and restoring a session are navigation.
    pub(super) unsafe fn open_folder(&mut self, location: ShellLocation, source: FolderSource) {
        #[cfg(test)]
        crate::runtime::trace(&format!("open-folder tree={} this-pc={}",source==FolderSource::Tree,location==ShellLocation::ThisPc));
        if self.session.ui.tab_sources().enabled(source) && self.picker.is_none()
            && !shell_registration::same_location(self.current_location(), &location)
        {
            unsafe { self.new_tab(location); }
        } else {
            unsafe { self.navigate_active(location, source == FolderSource::Tree); }
        }
    }
    unsafe fn navigate_active(&mut self,location:ShellLocation,from_tree:bool) {
        // Navigation within this tab drops the old view state. Capturing
        // hundreds of selected PIDLs just to discard them stalls Enter/Up.
        let mut tab=self.session.active_tab().clone();
        let replacing_pending_search=self.pending.as_ref().is_some_and(|p|matches!(p.tab.current(),ShellLocation::Search{..}));
        let interrupt_network=supersedes_network(self.pending.as_ref(),&location)
            || supersedes_network(self.queued.as_ref(),&location);
        let not_shown=self.pending.is_none() && self.shown_tab!=Some(tab.id);
        if tab.navigate(location)||replacing_pending_search||interrupt_network||not_shown||self.browser.is_none() {
            unsafe {self.request_navigation(NavigationRequest{from_tree,..NavigationRequest::new(tab)});}
        }
    }
    pub(super) unsafe fn navigation_completed(&mut self,location:ShellLocation) {
        // A posted Shell completion can arrive after the live view has moved on.
        // File change notifications are not user requests to navigate to a parent.
        if self.pending.is_none() && self.queued.is_none() && self.shown_tab==Some(self.session.active_tab().id) {
            if let (Some(current),Some(reported))=(self.current_location().as_path(),location.as_path()){
                if current.parent().is_some_and(|parent|crate::explorer_forwarder::same_path(parent,reported)){
                    let live=self.browser.as_ref().and_then(|b|unsafe{b.current_view()}.ok())
                        .and_then(|v|zsdesk_windows::shell::file_transfer::folder_path(&v).ok());
                    if live.as_deref().is_some_and(|p|crate::explorer_forwarder::same_path(p,current)){return;}
                    if zsdesk_windows::shell::file_transfer::recent_edit(self.view_hwnd) && current.is_dir(){
                        diagnostics::record("navigation","retain-directory-after-edit",None);
                        unsafe{self.navigate_current();}return;
                    }
                }
            }
        }
        self.apply_content_font();
        self.navigation_epoch=self.navigation_epoch.wrapping_add(1);
        self.view_hwnd=self.browser.as_ref().and_then(|b|b.view_window()).unwrap_or_default();
        if let Some(identity)=self.identity_for_source(self.browser_source){wheel_input::install(self.view_hwnd,self.hwnd,identity);
            let _=zsdesk_windows::shell::file_transfer::bind_origin(self.view_hwnd,identity.source,identity.tab,identity.epoch);}
        let previous_tab=self.shown_tab;
        let completed_request=self.pending.is_some();
        let completed_tab = self.pending.as_ref().map(|request| request.tab.id).or(self.shown_tab);
        let active_completion = completed_tab == Some(self.session.active_tab().id);
        if completed_request && active_completion && !self.background_pane && self.queued.is_none()
            && self.navigation_notice.take().is_some_and(|notice| notice==self.status) {
            let _=unsafe{KillTimer(Some(self.hwnd),TIMER_MESSAGE)};
            self.status.clear();
        }
        let location=self.pending.as_ref().map(|p|p.tab.current()).filter(|l|matches!(l,ShellLocation::Search{..})).cloned().unwrap_or(location);
        // The Shell can complete a navigation using a canonical GUID instead
        // of the alias originally requested, or navigate without a pending tab.
        if matches!(&location, ShellLocation::Shell { parsing_name, .. } if zsdesk_windows::shell::is_recycle_bin_name(parsing_name)) {
            self.browser_role = BrowserRole::RecycleBin;
        } else if self.browser_role == BrowserRole::RecycleBin {
            self.browser_role = BrowserRole::Ordinary;
            self.bin_contents = BinContents::default();
        }
        let to_search=matches!(&location,ShellLocation::Search{..}) || self.pending.as_ref().is_some_and(|p|Some(p.tab.current())==self.search_result.as_ref());
        if to_search {
            if active_completion { self.search_result=Some(location.clone()); }
            if completed_request {
                if let ShellLocation::Search { scope, .. } = &location {
                    let tab = self.pending.as_ref().map_or(self.session.active_tab().id, |request| request.tab.id);
                    let leaving = self.queued.as_ref().is_some_and(|request| request.tab.id == tab && !matches!(request.tab.current(), ShellLocation::Search { .. }));
                    if !leaving {
                        let origin = self.session.tabs.iter().find(|candidate| candidate.id == tab)
                            .map(|candidate| candidate.current().clone()).filter(|current| !matches!(current, ShellLocation::Search { .. }))
                            .unwrap_or_else(|| scope.clone().map(ShellLocation::Path).unwrap_or(ShellLocation::ThisPc));
                        let controls = self.search_panel.tabs.entry(tab).or_default();
                        controls.scope = scope.clone();
                        controls.origin.get_or_insert(origin);
                        if active_completion { self.search_panel.open = true; }
                    }
                }
            }
            if active_completion {
                self.search_scope = self.search_controls().origin;
                if !self.background_pane && self.queued.is_none() && unsafe{GetFocus()}!=self.search_edit {
                    if let ShellLocation::Search{query,..}=&location {
                        self.search_controls_mut().draft = Some(query.clone());
                        let _=unsafe{SetWindowTextW(self.search_edit,PCWSTR(wide(query).as_ptr()))};
                    }
                }
            }
        }
        else if self.pending.is_some() && active_completion {
            // Leaving the results: forget the scope and clear the box (unless typing).
            self.search_scope=None; self.search_result=None;
            self.search_controls_mut().origin = None;
            let scope=super::integrated_search::default_scope(&self.session.ui,&location);
            self.search_controls_mut().scope=scope;
            if !self.background_pane && unsafe {GetFocus()}!=self.search_edit {
                self.search_controls_mut().draft = Some(String::new());
                let _=unsafe {SetWindowTextW(self.search_edit,PCWSTR::null())};
            }
        }
        let mut from_tree=false;
        if let Some(mut request)=self.pending.take() {
            from_tree=request.from_tree;
            let names = request.take_selection(self.session.active_tab().id, &location, self.queued.is_some());
            request.tab.replace_current(location);
            if let Some(index)=self.session.tabs.iter().position(|t|t.id==request.tab.id) {
                request.tab.locked=self.session.tabs[index].locked;
                self.shown_tab=Some(request.tab.id);
                self.session.tabs[index]=request.tab;
                if self.queued.is_none() {
                    if self.session.tabs[index].view.as_ref().is_none_or(|view|view.columns.is_empty()) {
                        self.apply_default_columns(index);
                    }
                    if let (Some(browser),Some(view))=(&self.browser,&self.session.tabs[index].view) {
                        if names.is_empty() {
                            unsafe {browser.restore_view(view);}
                        } else if let Ok(shell)=unsafe{browser.current_view()} {
                            // A reveal owns the selection and scroll position. Replaying
                            // an old tab's PIDLs can scroll away after enumeration.
                            zsdesk_windows::shell::restore_view_layout(&shell,view);
                        }
                    }
                    self.defer_selection(names,false);
                }
            } else {self.shown_tab=None;}
        } else if let Some(id)=self.shown_tab {
            if let Some(tab)=self.session.tabs.iter_mut().find(|t|t.id==id) {tab.navigate(location);}
        }
        if self.queued.is_none() && self.shown_tab!=Some(self.session.active_tab().id) {
            self.queued=Some(NavigationRequest::new(self.session.active_tab().clone()));
        }
        self.publish_listary_folder();
        // A preferences transaction needs a real primary session, not the
        // default This PC tab. Only coalesce navigation within a saved tab.
        let changed_tab = previous_tab.is_none() || previous_tab != self.shown_tab;
        if self.picker.is_none() && self.queued.is_none() {
            if changed_tab || self.session.bookmarks != self.bookmarks_saved
                || unsafe { SetTimer(Some(self.hwnd), TIMER_NAV_SAVE, 420, None) } == 0
            {
                self.save();
            }
        }
        if !self.background_pane && self.queued.is_none() { self.restore_folder_layout(); }
        if self.queued.is_none(){
            // Picture templates can switch to icon view after OnNavigationComplete.
            // Coalesce rapid navigation and only revisit the final layout.
            unsafe{SetTimer(Some(self.hwnd),TIMER_SHELL_HEADER,160,None);}
            self.schedule_name_fit();
            self.sync_organizer();
            if self.session.ui.thumbnail_folder_sizes {unsafe{SetTimer(Some(self.hwnd),TIMER_FOLDER_SIZES,100,None);}}
        }
        unsafe {self.rebuild_tabs();}
        if self.queued.is_none() {
            let current=self.current_location().clone();
            // Like Explorer, the tree and the file view sync differently: a tree
            // click keeps the clicked row; any other navigation never opens
            // tree branches unless "展开到打开的文件夹" is on.
            if !self.background_pane && !matches!(&current,ShellLocation::Search{..}){if let Some(tree)=self.tree.as_ref().filter(|_|self.session.ui.show_tree) {
                let _=unsafe{KillTimer(Some(self.hwnd),TIMER_NAV_TREE)};
                if from_tree || self.picker.is_some() {
                    // In Office pickers the left row is the starting location. Browsing
                    // below it must not synchronously expand or steal focus from DefView.
                    unsafe {tree.adopt_location(&current);}
                } else if unsafe{SetTimer(Some(self.hwnd),TIMER_NAV_TREE,if changed_tab{50}else{125},None)}==0 {
                    unsafe {tree.select_location_with_policy(&current,self.navigation_auto_expand());}
                }
            }}
            self.theme_children();
            self.refresh_status();
            if completed_request{if let ShellLocation::Search{query,..}=&current{self.start_fast_search(query);super::context_menu::schedule_prewarm(self.hwnd);}}
            self.relayout();self.position_children();
        }
        if let Some(request)=self.queued.take() {unsafe {self.request_navigation(request);}}
        else {unsafe{self.drain_open_requests();}}
    }
    pub(super) unsafe fn navigation_failed(&mut self) {
        unsafe { self.navigation_error(None); }
    }
    pub(super) unsafe fn navigation_error(&mut self, error:Option<windows::core::Error>) {
        let Some(request)=self.pending.take() else {return;};
        self.navigation_epoch=self.navigation_epoch.wrapping_add(1);
        self.cancel_fast_search();self.browser_role=BrowserRole::Ordinary;
        if self.queued.is_none() {
            let target=request.tab.current();
            let failed=target.address();
            let network=network_destination(target);
            let code=error.as_ref().map(|e|e.code().0);
            diagnostics::record("navigation",if network{"network-open-failed"}else{"open-failed"},code);
            let message=match error {
                Some(error) => format!("0x{:08X}  {}  ·  {}",error.code().0 as u32,
                    error.message(),zsdesk_core::tr_format!("无法打开：{failed}",failed=failed)),
                None if network => zsdesk_core::tr_format!("Windows 无法打开网络位置：{failed}",failed=failed),
                None => zsdesk_core::tr_format!("无法打开：{failed}",failed=failed),
            };
            self.show_message(message);
            self.navigation_notice=Some(self.status.clone());
        }
        if self.queued.is_none() {
            if let Some(index)=self.session.tabs.iter().position(|t|Some(t.id)==self.shown_tab) {self.session.active_tab=index;
                if self.columns.active&&!self.background_pane{self.restore_folder_layout();}
            }
        }
        unsafe {self.rebuild_tabs();}
        if self.queued.is_none(){if let Some(identity)=self.identity_for_source(self.browser_source){let _=zsdesk_windows::shell::file_transfer::bind_origin(self.view_hwnd,identity.source,identity.tab,identity.epoch);}}
        if let Some(request)=self.queued.take() {unsafe {self.request_navigation(request);}}
        else {unsafe{self.drain_open_requests();}}
    }
    // Evict at most one tab per open. Enabling the preference must never
    // close a whole restored session, and Ctrl+Shift+T bypasses the limit.
    pub(super) fn make_tab_room(&mut self) {
        if !self.session.ui.limit_folder_tabs || self.picker.is_some() {return;}
        if let Some(index)=least_recent_tab(&self.session.tabs,self.session.active_tab,&self.recent_tabs,
            [self.shown_tab,self.pending.as_ref().map(|r|r.tab.id),self.queued.as_ref().map(|r|r.tab.id)]) {
            let removed=self.session.tabs.remove(index);
            if index<self.session.active_tab{self.session.active_tab-=1;}
            self.closed_tabs.push(removed);
            if self.closed_tabs.len()>20{self.closed_tabs.remove(0);}
        }
    }
    pub(super) unsafe fn new_tab(&mut self,location:ShellLocation) {
        if self.session.ui.reuse_folder_tabs && self.picker.is_none() {
            if let Some(index)=folder_tab(&self.session.tabs,self.session.active_tab,&location){
                unsafe{self.select_tab(index);}
                return;
            }
        }
        unsafe{self.fresh_tab(location);}
    }
    #[cfg_attr(test, track_caller)]
    pub(super) unsafe fn fresh_tab(&mut self,location:ShellLocation) {
        #[cfg(test)]
        crate::runtime::trace(&format!("new-tab from {} this-pc={}", std::panic::Location::caller(), location==ShellLocation::ThisPc));
        unsafe {self.capture_active();}
        let id=self.session.take_id();
        self.make_tab_room();
        self.session.tabs.push(ExplorerTab::new(id,location));
        self.session.active_tab=self.session.tabs.len()-1;
        unsafe {self.rebuild_tabs();self.navigate_current();}
    }
    pub(super) unsafe fn select_tab(&mut self,index:usize) {
        if index>=self.session.tabs.len(){return;}
        if index==self.session.active_tab{
            if supersedes_network(self.pending.as_ref(),self.current_location())
                || (self.pending.is_none() && self.shown_tab!=Some(self.session.active_tab().id)) {
                unsafe { self.navigate_current(); }
            }
            if self.side_tab_first.take().is_some(){self.side_tab_wheel=0;self.relayout();self.invalidate_rect(self.layout.tab_panel);}
            return;
        }
        self.end_address_edit();
        unsafe {self.capture_active();}
        self.session.active_tab=index;
        unsafe {self.rebuild_tabs();self.navigate_current();}
    }
    pub(super) unsafe fn close_tab(&mut self,index:usize) {
        unsafe { self.remove_tab(index, false); }
    }

    pub(super) unsafe fn remove_tab(&mut self, index: usize, transferred: bool) {
        let Some(tab) = self.session.tabs.get(index) else { return; };
        if tab.locked{self.show_message(zsdesk_core::i18n::text("此标签页已锁定，请先在右键菜单中解锁").into());return;}
        if self.is_last_window_tab(tab.id) {
            post(self.hwnd, close_prompt::LAST_TAB, tab.id as usize, transferred as isize);
            return;
        }
        if !transferred && !self.allow_close(close_prompt::Action::Tabs(1)) { return; }
        if self.session.tabs.len()==1 && self.session.ui.close_window_on_last_tab && self.close_last_pane_tab() {return;}
        unsafe {self.capture_active();}
        let active_id=self.session.active_tab().id;
        let removed=self.session.tabs.remove(index);
        self.closed_tabs.push(removed.clone());
        if self.closed_tabs.len()>20 {self.closed_tabs.remove(0);}
        if self.session.tabs.is_empty() {
            let id=self.session.take_id();self.session.tabs.push(ExplorerTab::new(id,ShellLocation::ThisPc));
        }
        self.session.active_tab=self.session.tabs.iter().position(|t|t.id==active_id).unwrap_or(index.min(self.session.tabs.len()-1));
        if self.queued.as_ref().map(|r|r.tab.id)==Some(removed.id) {self.queued=None;}
        unsafe {self.rebuild_tabs();}
        if removed.id==active_id {unsafe {self.navigate_current();}}
        self.save();
    }
    pub(super) unsafe fn reopen_tab(&mut self) {
        if let Some(mut tab)=self.closed_tabs.pop() {
            unsafe {self.capture_active();}
            tab.id=self.session.take_id();self.session.tabs.push(tab);self.session.active_tab=self.session.tabs.len()-1;
            unsafe {self.rebuild_tabs();self.navigate_current();}
        }
    }
    pub(super) unsafe fn travel(&mut self,back:bool) {
        if self.pending.is_some(){return;}
        let mut tab=self.session.active_tab().clone();
        if (if back {tab.go_back()} else {tab.go_forward()}).is_some() {
            tab.view=None;unsafe {self.request_navigation(NavigationRequest::new(tab));}
        }
    }
    pub(super) unsafe fn go_up(&mut self) {
        let target=match self.current_location() {
            ShellLocation::Path(path)=>path.parent().map(|p|ShellLocation::Path(p.into())).unwrap_or(ShellLocation::ThisPc),
            ShellLocation::ThisPc=>return,
            location@ShellLocation::Shell {..}=>unsafe{zsdesk_windows::shell::shell_item(location)}.ok()
                .and_then(|item|unsafe{item.GetParent()}.ok())
                .and_then(|parent|unsafe{zsdesk_windows::shell::location_from_shell_item(&parent)})
                .unwrap_or(ShellLocation::ThisPc),
            ShellLocation::Search {scope,..}=>scope.clone().map(ShellLocation::Path).unwrap_or(ShellLocation::ThisPc),
        };
        unsafe {self.navigate_to(target);}
    }
    /// Refreshes breadcrumb, window title, search hint and button states.
    pub(super) unsafe fn update_address(&mut self) {
        if self.background_pane { return; }
        self.publish_listary_folder();
        unsafe { self.sync_search_tab_edit(); }
        let target=self.pending.as_ref().filter(|p|p.tab.id==self.session.active_tab().id).map(|p|p.tab.current().clone()).unwrap_or_else(||self.current_location().clone());
        if self.crumbs_for.as_ref()!=Some(&target) {
            self.crumbs=if let ShellLocation::Search{query,scope}=&target{
                vec![Crumb{title:scope.as_ref().map(|p|zsdesk_core::model::explorer::path_title(p)).unwrap_or_else(||zsdesk_core::i18n::text("全部本地磁盘").into()),
                    location:scope.clone().map(ShellLocation::Path).unwrap_or(ShellLocation::ThisPc)},
                    Crumb{title:zsdesk_core::tr_format!("搜索：{query}", query=query),location:target.clone()}]
            }else{unsafe {zsdesk_windows::shell::breadcrumb(&target)}};
            if self.crumbs.is_empty() {self.crumbs.push(zsdesk_windows::shell::Crumb{title:target.title(),location:target.clone()});}
            self.crumbs_for=Some(target.clone());
            self.layout_crumbs();
            let scope=if self.search_panel.open{self.search_controls().scope}else{super::integrated_search::default_scope(&self.session.ui,&target)};
            let cue=wide(&match scope {
                Some(path) => zsdesk_core::tr_format!("搜索 {}", zsdesk_core::model::explorer::path_title(&path)),
                None => zsdesk_core::i18n::text("快速搜索全部本地磁盘").to_string(),
            });
            unsafe {SendMessageW(self.search_edit,EM_SETCUEBANNER,Some(WPARAM(1)),Some(LPARAM(cue.as_ptr() as isize)));}
        }
        // Switching tabs restores that tab's query; live typing owns the EDIT
        // text until its pending navigation catches up.
        if self.pending.is_none() && self.queued.is_none() && self.shown_tab == Some(self.session.active_tab().id)
            && unsafe { GetFocus() } != self.search_edit {
            let query = match &target { ShellLocation::Search { query, .. } => query.as_str(), _ => "" };
            if window_text(self.search_edit) != query {
                let _ = unsafe { SetWindowTextW(self.search_edit, PCWSTR(wide(query).as_ptr())) };
            }
        }
        // Do not overwrite an address while the user is editing it.
        if self.address_editing && unsafe {GetFocus()}!=self.address_edit {
            self.end_address_edit();
            let _=unsafe {SetWindowTextW(self.address_edit,PCWSTR(wide(&target.address()).as_ptr()))};
        }
        let title=if let Some(picker)=&self.picker{format!("{} — {} - ZSDesk",picker.options.title,target.title())}else{format!("{} - ZSDesk",target.title())};
        let _=unsafe {SetWindowTextW(self.hwnd,PCWSTR(wide(&title).as_ptr()))};
        self.invalidate();
    }
    pub(super) unsafe fn focus_address(&mut self) {
        self.address_editing=true;
        if let Some(identity)=self.identity_for_source(self.browser_source) {address_input::begin(self.address_edit,self.hwnd,identity);}
        self.hover_crumb=None;
        let text=match self.current_location() {ShellLocation::ThisPc=>zsdesk_core::i18n::text("此电脑").to_string(),l=>l.address()};
        let _=unsafe {SetWindowTextW(self.address_edit,PCWSTR(wide(&text).as_ptr()))};
        self.position_children();
        let _=unsafe {SetFocus(Some(self.address_edit))};
        unsafe {SendMessageW(self.address_edit,EM_SETSEL,Some(WPARAM(0)),Some(LPARAM(-1)));}
        self.invalidate_rect(self.layout.nav_row);
    }
    pub(super) fn end_address_edit(&mut self) {
        if !self.address_editing {return;}
        self.address_editing=false;
        address_input::end(self.address_edit);
        let _=unsafe {ShowWindow(self.address_edit,SW_HIDE)};
        self.invalidate_rect(self.layout.nav_row);
    }
    pub(super) unsafe fn commit_address(&mut self) {
        let text=window_text(self.address_edit);
        unsafe{self.commit_address_text(&text);}
    }
    pub(super) unsafe fn commit_address_text(&mut self,text:&str) {
        if text.encode_utf16().count()>32767||text.contains('\0'){self.show_message(zsdesk_core::i18n::text("路径过长或包含无效字符").into());return;}
        if matches!(self.current_location(),ShellLocation::Shell{parsing_name,pidl:Some(_),..} if parsing_name.trim().is_empty())
            &&text.trim()==self.current_location().address(){
            // A provider label is display-only. Preserve its PIDL when the
            // user accepts an unchanged address instead of parsing the label.
            self.end_address_edit();self.focus_view();return;
        }
        if let Some(request)=super::terminal::parse(&text) {
            match request {
                Ok(request)=>if self.launch_terminal(&request) { self.end_address_edit(); },
                Err(message)=>self.show_message(message.into()),
            }
            return;
        }
        let lower=text.trim().to_ascii_lowercase();
        if !crate::edition::network() && ["ftp://","sftp://","ssh://","smb://"].iter().any(|s|lower.starts_with(s)) {
            self.show_message(zsdesk_core::tr_format!("ZSDesk {} 不支持 FTP/SSH 地址，请使用网络版或全量版", crate::edition::name()));
            return;
        }
        if sftp_to_unc(text.trim()).is_some() && !sshfs_installed() {
            self.show_message(zsdesk_core::i18n::text("SFTP/SSH 访问需要先安装 SSHFS-Win（WinFsp），安装后可直接输入 sftp:// 地址").into());
            return;
        }
        match parse_address(text) {
            Some(location)=>{
                let location=match resolve_relative_address(location,self.current_location()){
                    Ok(location)=>location,Err(message)=>{self.show_message(message);return;},
                };
                self.end_address_edit();
                unsafe {self.navigate_to(location);}
                if let Some(browser)=&self.browser {unsafe {browser.focus();}}
            },
            None=>{self.show_message(zsdesk_core::i18n::text("请输入文件夹路径").into());}
        }
    }
}
fn resolve_relative_address(location:ShellLocation,current:&ShellLocation)->Result<ShellLocation,String>{
    let ShellLocation::Path(path)=&location else{return Ok(location);};
    if path.is_absolute(){return Ok(location);}
    if matches!(path.components().next(),Some(std::path::Component::Prefix(_))){return Err(zsdesk_core::i18n::text("请输入包含盘符和反斜杠的完整路径").into());}
    let base=current.as_path().filter(|path|path.is_absolute()).ok_or_else(||zsdesk_core::i18n::text("当前位置不是文件系统目录，请输入完整路径").to_string())?;
    std::path::absolute(base.join(path)).map(ShellLocation::Path).map_err(|error|zsdesk_core::tr_format!("路径无效：{error}", error=error))
}
pub(super) fn parse_address(text:&str)->Option<ShellLocation> {
    parse_address_with(text,|name|std::env::var(name).ok())
}
/// `lookup` resolves `%NAME%` references; tests pass a fixed table.
fn parse_address_with(text:&str,lookup:impl Fn(&str)->Option<String>)->Option<ShellLocation> {
    let expanded=expand_environment(text.trim().trim_matches('"'),lookup);
    let text=expanded.trim().trim_matches('"');
    if text.is_empty(){return None;}
    if text=="此电脑" || text.eq_ignore_ascii_case("this pc") || text.eq_ignore_ascii_case("shell:MyComputerFolder") {return Some(ShellLocation::ThisPc);}
    if has_prefix(text,"shell:") || text.starts_with("::{") {return Some(ShellLocation::Shell{pidl:None, parsing_name:text.into(),title:"Shell".into()});}
    let lower=text.to_ascii_lowercase();
    // FTP sites open in the Windows Shell FTP folder.
    if lower.starts_with("ftp://") {
        let host=text[6..].split(['/','\\']).next().unwrap_or("FTP").rsplit('@').next().unwrap_or("FTP").to_string();
        return Some(ShellLocation::Shell{pidl:None, parsing_name:text.into(),title:host});
    }
    // Windows filesystem APIs tolerate mixed separators but the Shell parser
    // used for navigation can reject the same NAS path. Preserve verbatim paths.
    let normalized;
    let text=if (text.starts_with(r"\\") || text.starts_with("//")) && text.contains('/')
        && !text.starts_with(r"\\?\") && !text.starts_with(r"\\.\") {
        normalized=text.replace('/',"\\"); normalized.as_str()
    } else {text};
    let server = text.strip_prefix(r"\\").or_else(|| {
        text.get(..6).filter(|prefix| prefix.eq_ignore_ascii_case("smb://")).map(|_| &text[6..])
    });
    if let Some(server) = server {
        let host = server.trim_end_matches(['/', '\\']);
        if !host.is_empty() && !matches!(host, "." | ".." | "?")
            && !host.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            return Some(ShellLocation::Shell { pidl:None, parsing_name:format!(r"\\{host}"), title:host.to_owned() });
        }
    }
    if let Some(unc)=smb_to_unc(text) {return Some(ShellLocation::Path(unc));}
    if let Some(unc)=sftp_to_unc(text) {return Some(ShellLocation::Path(unc));}
    // Shell resolves availability; there is no synchronous filesystem probe on the UI thread.
    Some(ShellLocation::Path(PathBuf::from(text)))
}

fn has_prefix(text:&str,prefix:&str)->bool {
    text.get(..prefix.len()).is_some_and(|head|head.eq_ignore_ascii_case(prefix))
}

/// Expands `%NAME%` like the Explorer address bar, so `%AppData%\Microsoft`
/// and `%TEMP%` open their folders. Undefined names and a lone `%` stay
/// literal: folder names may legitimately contain percent signs.
pub(super) fn expand_environment(text:&str,lookup:impl Fn(&str)->Option<String>)->std::borrow::Cow<'_,str> {
    if !text.contains('%') {return std::borrow::Cow::Borrowed(text);}
    let mut result=String::with_capacity(text.len());
    let mut rest=text;
    while let Some(start)=rest.find('%') {
        result.push_str(&rest[..start]);
        let after=&rest[start+1..];
        let Some(end)=after.find('%') else {result.push_str(&rest[start..]);return result.into();};
        let name=&after[..end];
        match (!name.is_empty() && !name.contains(['=','\0','\\','/'])).then(||lookup(name)).flatten() {
            Some(value)=>{result.push_str(&value);rest=&after[end+1..];}
            // Keep the unmatched `%NAME` and rescan from the closing `%`, which
            // may begin the next reference, as ExpandEnvironmentStrings does.
            None=>{result.push('%');result.push_str(name);rest=&after[end..];}
        }
    }
    result.push_str(rest);
    result.into()
}

/// `smb://host/share/dir` → `\\host\share\dir`.
pub(super) fn smb_to_unc(text:&str)->Option<PathBuf> {
    let rest=strip_scheme(text,&["smb://"])?;
    let rest=rest.trim_matches('/');
    if rest.is_empty() {return None;}
    // A copied SMB URL can encode spaces or UTF-8 characters. Decode only
    // within path components, never turn escaped bytes into new separators.
    let mut components=rest.split(['/', '\\']);
    let mut unc=format!(r"\\{}",components.next()?);
    for part in components.filter(|v|!v.is_empty()) {
        unc.push('\\');
        unc.push_str(&decode_smb_component(part));
    }
    Some(PathBuf::from(unc))
}
fn decode_smb_component(part:&str)->std::borrow::Cow<'_,str>{
    if !part.contains('%'){return part.into();}
    let bytes=part.as_bytes();
    let mut result=Vec::with_capacity(bytes.len());
    let mut at=0;
    while at<bytes.len(){
        if bytes[at]==b'%' {
            if let Some(value)=part.get(at+1..at+3).filter(|v|v.bytes().all(|b|b.is_ascii_hexdigit()))
                .and_then(|v|u8::from_str_radix(v,16).ok())
                .filter(|v| !matches!(*v,0|b'/'|b'\\'|b':')) {
                result.push(value);at+=3;continue;
            }
        }
        result.push(bytes[at]);at+=1;
    }
    match String::from_utf8(result) {
        Ok(decoded) if !matches!(decoded.as_str(),"."|"..") => decoded.into(),
        _=>part.into(),
    }
}

/// `sftp://user@host:port/path` (or `ssh://`) → SSHFS-Win path
/// `\\sshfs.r\user@host!port\path` (absolute path on the server).
pub(super) fn sftp_to_unc(text:&str)->Option<PathBuf> {
    let rest=strip_scheme(text,&["sftp://","ssh://"])?;
    let (authority,path)=rest.split_once('/').unwrap_or((rest,""));
    if authority.is_empty() {return None;}
    let (user_host,port)=match authority.rsplit_once(':') {
        Some((h,p)) if !p.is_empty() && p.chars().all(|c|c.is_ascii_digit()) => (h,Some(p)),
        _ => (authority,None),
    };
    let mut target=format!(r"\\sshfs.r\{user_host}");
    if let Some(port)=port.filter(|p|*p!="22") {target.push('!');target.push_str(port);}
    for part in path.split('/').filter(|p|!p.is_empty()) {target.push('\\');target.push_str(part);}
    Some(PathBuf::from(target))
}

fn strip_scheme<'a>(text:&'a str,schemes:&[&str])->Option<&'a str> {
    schemes.iter().find_map(|s| text.get(..s.len()).filter(|head|head.eq_ignore_ascii_case(s)).and_then(|_|text.get(s.len()..)))
}

/// SSHFS-Win (WinFsp) provides the `\\sshfs*` network provider used for SFTP.
pub(super) fn sshfs_installed()->bool {
    ["ProgramFiles","ProgramFiles(x86)"].iter().filter_map(|v|std::env::var_os(v))
        .any(|dir|std::path::Path::new(&dir).join(r"SSHFS-Win\bin\sshfs-win.exe").exists())
}
pub(super) fn window_text(hwnd:HWND)->String {
    let length=unsafe {GetWindowTextLengthW(hwnd)}.max(0) as usize;
    let mut buffer=vec![0;length+1];let copied=unsafe {GetWindowTextW(hwnd,&mut buffer)}.max(0) as usize;
    String::from_utf16_lossy(&buffer[..copied])
}
#[cfg(test)] mod tests {
    use super::*;
    #[test]fn relative_addresses_use_the_visible_folder_not_the_program_directory(){
        let current=ShellLocation::Path(r"D:\工程\资料".into());
        assert_eq!(resolve_relative_address(ShellLocation::Path("中文目录".into()),&current).unwrap(),ShellLocation::Path(r"D:\工程\资料\中文目录".into()));
        assert_eq!(resolve_relative_address(ShellLocation::Path(r"..\图纸".into()),&current).unwrap(),ShellLocation::Path(r"D:\工程\图纸".into()));
        assert_eq!(resolve_relative_address(ShellLocation::Path(r"\根目录".into()),&current).unwrap(),ShellLocation::Path(r"D:\根目录".into()));
        assert!(resolve_relative_address(ShellLocation::Path("相对目录".into()),&ShellLocation::ThisPc).is_err());
        assert!(resolve_relative_address(ShellLocation::Path("C:目录".into()),&current).is_err());
    }
    #[test] fn unicode_addresses_never_slice_through_a_character() {
        for text in [r"D:\中文目录",r"C:\施工日志",r"E:\资料\图纸",r"\\服务器\共享\工程","中文目录","😀文件夹",r"C:\é中\文件"] {
            assert_eq!(parse_address(text),Some(ShellLocation::Path(text.into())),"{text}");
            assert_eq!(sftp_to_unc(text),None);assert_eq!(smb_to_unc(text),None);
        }
        for prefix in ["", "C:", "C:\\", "\\\\"] {for character in ['中','é','😀','한'] {
            for count in 1..=10 {let text=format!("{prefix}{}",character.to_string().repeat(count));
                assert!(parse_address(&text).is_some());assert!(sftp_to_unc(&text).is_none());}
        }}
    }
    #[test] fn bare_server_names_open_the_namespace_and_shares_remain_paths(){
        for text in [r"\\fnos",r"\\fnos\","smb://fnos/"] {
            assert!(matches!(parse_address(text),Some(ShellLocation::Shell{parsing_name,..}) if parsing_name==r"\\fnos"));
        }
        assert_eq!(parse_address(r"\\fnos\share"),Some(ShellLocation::Path(PathBuf::from(r"\\fnos\share"))));
    }
    #[test] fn address_accepts_shell_unc_and_quoted_paths_without_io() {
        assert_eq!(parse_address("  此电脑 "),Some(ShellLocation::ThisPc));
        assert_eq!(parse_address("\"D:\\not-yet-mounted\\folder\""),Some(ShellLocation::Path(PathBuf::from("D:\\not-yet-mounted\\folder"))));
        assert!(matches!(parse_address("shell:RecycleBinFolder"),Some(ShellLocation::Shell{..})));
        assert_eq!(parse_address(" "),None);
        assert!(matches!(parse_address("Shell:Fonts"),Some(ShellLocation::Shell{parsing_name,..}) if parsing_name=="Shell:Fonts"));
    }
    #[test] fn address_expands_environment_variables_like_explorer() {
        let lookup=|name:&str|match name.to_ascii_lowercase().as_str() {
            "appdata"=>Some(r"C:\Users\me\AppData\Roaming".to_string()),
            "temp"=>Some(r"C:\Users\me\AppData\Local\Temp".to_string()),
            "programfiles(x86)"=>Some(r"C:\Program Files (x86)".to_string()),
            _=>None,
        };
        assert_eq!(parse_address_with("%appdata%",lookup),Some(ShellLocation::Path(PathBuf::from(r"C:\Users\me\AppData\Roaming"))));
        assert_eq!(parse_address_with(" \"%TEMP%\\zs\" ",lookup),Some(ShellLocation::Path(PathBuf::from(r"C:\Users\me\AppData\Local\Temp\zs"))));
        assert_eq!(parse_address_with("%ProgramFiles(x86)%\\Common Files",lookup),
            Some(ShellLocation::Path(PathBuf::from(r"C:\Program Files (x86)\Common Files"))));
        assert_eq!(expand_environment(r"D:\100%\%missing%\%temp%",lookup),r"D:\100%\%missing%\C:\Users\me\AppData\Local\Temp");
        assert_eq!(expand_environment("50%",lookup),"50%");
        assert_eq!(expand_environment("%%temp%",lookup),r"%C:\Users\me\AppData\Local\Temp");
        assert!(matches!(expand_environment(r"C:\plain",lookup),std::borrow::Cow::Borrowed(_)));
    }
    #[test] fn remote_addresses_map_to_shell_and_unc() {
        for text in [r"\\NAS/共享/项目 A","//NAS/共享/项目 A","smb://NAS/%E5%85%B1%E4%BA%AB/项目%20A"] {
            let location=parse_address(text).unwrap();
            assert_eq!(location.address(),r"\\NAS\共享\项目 A");
            assert!(network_destination(&location));
        }
        assert_eq!(parse_address(r"\\NAS\share\A%20B").unwrap().address(),r"\\NAS\share\A%20B");
        assert_eq!(smb_to_unc("smb://host/share/%2e%2e/a%2Fb/%5C/%00").unwrap().as_os_str(),
            r"\\host\share\%2e%2e\a%2Fb\%5C\%00");
        assert!(network_destination(&parse_address("shell:NetworkPlacesFolder").unwrap()));
        assert!(network_destination(&parse_address(r"\\NAS").unwrap()));
        assert!(!network_destination(&ShellLocation::ThisPc));
        assert!(!network_destination(&parse_address("shell:Downloads").unwrap()));
        assert!(matches!(parse_address("ftp://user@ftp.example.com/pub"),Some(ShellLocation::Shell{title,..}) if title=="ftp.example.com"));
        assert_eq!(parse_address("smb://nas/共享/文档"),Some(ShellLocation::Path(PathBuf::from(r"\\nas\共享\文档"))));
        assert_eq!(sftp_to_unc("sftp://dev@10.0.0.5/var/log"),Some(PathBuf::from(r"\\sshfs.r\dev@10.0.0.5\var\log")));
        assert_eq!(sftp_to_unc("SSH://dev@host:2222"),Some(PathBuf::from(r"\\sshfs.r\dev@host!2222")));
        assert_eq!(sftp_to_unc("sftp://host:22/"),Some(PathBuf::from(r"\\sshfs.r\host")));
        assert_eq!(sftp_to_unc("sftp://"),None);
        assert_eq!(sftp_to_unc(r"C:\sftp"),None);
    }
    #[test]
    fn network_interrupt_only_supersedes_a_different_target() {
        let local=ShellLocation::ThisPc;
        for name in [r"\\nas\共享",r"\\NAS",r"\\?\UNC\nas\share\dir",
            "shell:NetworkPlacesFolder","shell:::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
            r"::{f02c1a0d-be21-4350-88b0-7367fc96ef3c}\server"] {
            let location=parse_address(name).unwrap();
            let pending=NavigationRequest::new(ExplorerTab::new(7,location.clone()));
            assert!(supersedes_network(Some(&pending),&local),"{name}");
            assert!(!supersedes_network(Some(&pending),&location),"{name}");
        }
        let ordinary=NavigationRequest::new(ExplorerTab::new(1,local.clone()));
        assert!(!supersedes_network(Some(&ordinary),&parse_address("shell:Downloads").unwrap()));
        assert!(!supersedes_network(None,&local));
    }
}

#[cfg(test)]mod results_exit_tests{
    use super::*;
    #[test]
    fn reveal_is_bound_to_one_tab_and_directory() {
        let a = ShellLocation::Path(r"C:\a".into());
        let b = ShellLocation::Path(r"C:\b".into());
        let mut req = NavigationRequest::new(ExplorerTab::new(7, a.clone()));
        req.selection.push("same.txt".into());
        assert!(req.clone().take_selection(8, &a, false).is_empty());
        assert!(req.clone().take_selection(7, &b, false).is_empty());
        assert!(req.clone().take_selection(7, &a, true).is_empty());
        assert_eq!(req.take_selection(7, &a, false), vec![std::ffi::OsString::from("same.txt")]);
        assert!(req.take_selection(7, &a, false).is_empty());
    }
    #[test]
    fn admission_counts_posted_requests_and_rolls_back_post_failure() {
        let mut state = WindowState::new(ExplorerSession::default(), PathBuf::new(), None, false);
        let request = |i: usize| crate::instance::OpenRequest {
            location: ShellLocation::Path(PathBuf::from(format!(r"E:\test\{i}"))),
            selection: None, selections: Vec::new(),
        };
        assert!(!state.enqueue_open(request(0), || false));
        assert!(state.open_inbox.is_empty());
        state.other_pane.open_requests.push_back(request(0));
        for i in 1..OPEN_LIMIT { assert!(state.enqueue_open(request(i), || true)); }
        assert!(state.enqueue_open(request(OPEN_LIMIT-1), || panic!("duplicate was posted")));
        assert!(!state.enqueue_open(request(OPEN_LIMIT), || panic!("full queue must reject before posting")));
        state.open_inbox.pop_front();
        assert!(state.enqueue_open(request(OPEN_LIMIT), || true));
    }
    #[test]
    fn burst_coalesces_same_reveal_but_keeps_distinct_items_and_order() {
        let mut state = WindowState::new(ExplorerSession::default(), PathBuf::new(), None, false);
        let request = |folder: &str, item: &str| crate::instance::OpenRequest {
            location: ShellLocation::Path(folder.into()), selection: Some(item.into()), selections: Vec::new(),
        };
        assert!(state.enqueue_open(request(r"C:\a", "1.txt"), || true));
        for _ in 0..50 {
            let mut packet=request("c:/a/", "1.txt");
            packet.selections.push(packet.selection.take().unwrap());
            assert!(state.enqueue_open(packet, || panic!("duplicate request posted")));
        }
        for (folder, file) in [(r"C:\a", "2.txt"), (r"C:\b", "2.txt"), (r"C:\a", "1.txt")] {
            assert!(state.enqueue_open(request(folder, file), || true));
        }
        assert_eq!(state.open_inbox.len(), 4);
        state.session_ending=true;
        assert!(!state.enqueue_open(request(r"C:\a","1.txt"), || panic!("closing window")));
    }
    #[test]
    fn late_reveal_joins_only_the_matching_inflight_navigation() {
        let mut state = WindowState::new(ExplorerSession::default(), PathBuf::new(), None, false);
        let folder = ShellLocation::Path(r"C:\fixture".into());
        let tab = ExplorerTab::new(state.session.active_tab().id, folder.clone());
        state.pending = Some(NavigationRequest::new(tab));
        let reveal = |name: &str| crate::instance::OpenRequest {
            location: folder.clone(), selection: Some(name.into()), selections: Vec::new(),
        };
        for _ in 0..40 { unsafe { state.open_requested(reveal("a.txt")); } }
        assert_eq!(state.pending.as_ref().unwrap().selection, [std::ffi::OsString::from("a.txt")]);
        assert!(state.open_requests.is_empty());
        for _ in 0..40 { unsafe { state.open_requested(reveal("b.txt")); } }
        assert_eq!(state.open_requests.len(), 1);
        unsafe { state.open_requested(reveal("a.txt")); }
        assert_eq!(state.open_requests.len(), 2);
        state.open_requests.clear();
        state.pending.as_mut().unwrap().tab.id += 1;
        unsafe { state.open_requested(reveal("a.txt")); }
        assert_eq!(state.open_requests.len(), 1);
    }
    #[test]fn repeated_opens_of_active_folder_cannot_strand_the_reveal_queue(){
        let mut state=WindowState::new(ExplorerSession::default(),std::path::PathBuf::from("queue-test.json"),None,false);
        // Model a completed navigation. An active tab with no shown view
        // still needs a real Shell host, which this queue-only fixture lacks.
        state.shown_tab=Some(state.session.active_tab().id);
        let epoch=state.navigation_epoch;
        for _ in 0..3{
            state.open_requests.push_back(crate::instance::OpenRequest{location:ShellLocation::ThisPc,selection:None,selections:Vec::new()});
        }
        unsafe{state.drain_open_requests();}
        assert!(state.open_requests.is_empty());
        assert!(state.pending.is_none());
        assert!(state.queued.is_none());
        assert_eq!(state.navigation_epoch,epoch);
    }
    #[test]fn folder_navigation_retires_results_drop_and_navigation_restrictions(){
        for target in [ShellLocation::ThisPc,ShellLocation::Path(PathBuf::from(r"E:\资料"))]{
            assert!(leaves_results(BrowserRole::Results,false,&target));
            assert!(leaves_results(BrowserRole::Fresh,true,&target));
            assert!(!leaves_results(BrowserRole::Ordinary,false,&target));
        }
        let search=ShellLocation::Search{query:"文件".into(),scope:None};
        assert!(!leaves_results(BrowserRole::Results,true,&search));
    }
}

impl WindowState {
    /// Opens a folder with the user's default detail columns, unless that
    /// folder's columns were changed away from the default.
    fn apply_default_columns(&self,index:usize) {
        let prefs=&self.session.ui.columns;
        let Some(path)=self.session.tabs.get(index).and_then(|tab|tab.current().as_path()) else {return;};
        if !prefs.uses_folder_default(path) {return;}
        if let Some(browser)=&self.browser {browser.apply_folder_columns(&prefs.folder_default,prefs.folder_default_dpi);}
    }
    /// Keeps the search results layout and per-folder column exceptions in the
    /// shared profile, so every window and later searches reuse them.
    fn remember_columns(&mut self,tab:u64,view:&zsdesk_core::model::explorer::ShellViewState) {
        if view.columns.is_empty() || self.picker.is_some() {return;}
        let Some(location)=self.session.tabs.iter().find(|t|t.id==tab).map(|t|t.current().clone()) else {return;};
        let columns=view.columns.clone();let dpi=view.column_dpi;
        let changed=match &location {
            ShellLocation::Search{..} if self.browser_role==BrowserRole::Results => {
                let prefs=&mut self.session.ui.columns;
                if prefs.search_results==columns && prefs.search_results_dpi==dpi {false}
                else {prefs.search_results=columns.clone();prefs.search_results_dpi=dpi;true}
            }
            location => match location.as_path() {
                Some(path) => self.session.ui.columns.note_folder_columns(path,&columns),
                None => false,
            },
        };
        if !changed {return;}
        let path=location.as_path().map(std::path::Path::to_path_buf);
        let result=crate::storage::update_shared_ui(&self.config_path,|ui|{
            match &path {
                None => {ui.columns.search_results=columns;ui.columns.search_results_dpi=dpi;}
                Some(path) => {ui.columns.note_folder_columns(path,&columns);}
            }
            ui.columns.clone()
        });
        if let Ok(columns)=result {self.session.ui.columns=columns;}
    }
}
