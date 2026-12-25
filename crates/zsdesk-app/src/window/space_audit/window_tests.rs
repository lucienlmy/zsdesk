use super::*;
#[test]
fn units_are_binary_and_keep_large_sizes() {
    assert_eq!(size(0), "0 B");
    assert_eq!(size(1024), "1.00 KiB");
    assert_eq!(size(5368709120), "5.00 GiB");
}
#[test]
#[ignore = "Creates only hidden controls and synthetic folders under ZSDESK_NATIVE_TEST_OUTPUT"]
fn native_readonly_audit_and_cancel() -> Result<()> {
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let root = PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").unwrap())
        .join(format!("audit-fixture-{}", std::process::id()));
    fs::create_dir(&root)?;
    let source = root.join("项目 A");
    let venv = source.join("tools");
    fs::create_dir_all(venv.join("Scripts"))?;
    fs::write(venv.join("pyvenv.cfg"), b"cfg")?;
    fs::write(venv.join("Scripts/python.exe"), b"stub")?;
    fs::create_dir_all(source.join("empty/.pytest_cache"))?;
    fs::write(source.join("empty/.pytest_cache/CACHEDIR.TAG"), b"tag")?;
    let target = source.join("target");
    for sub in [".fingerprint", "build", "deps"] {
        fs::create_dir_all(target.join("debug").join(sub))?;
    }
    fs::write(target.join(".rustc_info.json"), b"{}")?;
    fs::write(target.join("debug/deps/payload"), [0u8; 1024])?;
    fs::write(
        root.join("cleanup-rules.json"),
        serde_json::to_vec(&serde_json::json!({"version":1,"user_caches":false,"roots":[source]}))?,
    )?;
    struct Owned(HWND);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
    let fg = unsafe { GetForegroundWindow() };
    let owner = Owned(unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Audit test"),
            WS_POPUP,
            -28000,
            -28000,
            200,
            200,
            None,
            None,
            None,
            None,
        )
    }?);
    let id = pane_input::Identity {
        source: 45,
        tab: 1,
        epoch: 1,
    };
    let dialog = Owned(create(
        owner.0,
        id,
        &root.join("profile.json"),
        Some(&source),
        false,
    )?);
    let state = unsafe { &*(GetWindowLongPtrW(dialog.0, GWLP_USERDATA) as *const Ticket) };
    let button = |id| unsafe {
        SendMessageW(dialog.0, WM_COMMAND, Some(WPARAM(id)), None);
    };
    assert!(state.borrow().job.is_none());
    render(dialog.0, &root, "home.bmp")?;
    for cmd in [CURRENT, PRESETS] {
        button(cmd);
        let deadline = Instant::now() + Duration::from_secs(8);
        while state.borrow().job.is_some() {
            assert!(Instant::now() < deadline);
            unsafe {
                SendMessageW(dialog.0, WM_TIMER, Some(WPARAM(TIMER)), None);
            }
            thread::sleep(Duration::from_millis(8));
        }
        let s = state.borrow();
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.rows[0].bytes, 1024);
        assert_eq!(s.rows[1].bytes, 4);
        assert_eq!(s.rows[0].count, 1);
        assert_eq!(s.rows[0].sample, target.join("debug/deps/payload"));
        assert_eq!(
            unsafe { SendMessageW(s.table, LVM_GETITEMCOUNT, None, None) }.0,
            2
        );
    }

    use std::io::Write;
    let mut z = zip::ZipWriter::new(fs::File::create(source.join("一致.zip"))?);
    z.start_file("样本.txt", zip::write::SimpleFileOptions::default())?;
    z.write_all(b"demo")?;
    drop(z.finish()?);
    fs::write(source.join("样本.txt"), b"demo")?;
    fs::write(source.join("不能核对.zip"), b"invalid")?;
    for i in 1..=4 {
        fs::write(source.join(format!("文稿-v{i}.txt")), b"duplicate")?;
    }
    for (cmd, expected) in [(ZIP, 2usize), (VERSIONS, 4usize)] {
        button(cmd);
        let deadline = Instant::now() + Duration::from_secs(12);
        while state.borrow().job.is_some() {
            assert!(Instant::now() < deadline);
            unsafe {
                SendMessageW(dialog.0, WM_TIMER, Some(WPARAM(TIMER)), None);
            }
            thread::sleep(Duration::from_millis(8));
        }
        let table = state.borrow().table;
        let eligible = |i: usize| {
            state.borrow().rows[i]
                .review
                .as_ref()
                .unwrap()
                .action
                .is_some()
        };
        assert_eq!(
            state.borrow().rows.len() + state.borrow().other_rows.len(),
            expected,
            "{:#?}",
            state.borrow().rows
        );
        assert!(state.borrow().choices().is_empty());
        let actionable: Vec<_> = (0..state.borrow().rows.len())
            .filter(|i| eligible(*i))
            .collect();
        assert_eq!(actionable.len(), 1);
        let check = |i: usize| {
            let item = LVITEMW {
                state: LIST_VIEW_ITEM_STATE_FLAGS(0x2000),
                stateMask: LIST_VIEW_ITEM_STATE_FLAGS(0xf000),
                ..Default::default()
            };
            unsafe {
                SendMessageW(
                    table,
                    LVM_SETITEMSTATE,
                    Some(WPARAM(i)),
                    Some(LPARAM((&item as *const LVITEMW) as isize)),
                );
            }
        };
        assert_eq!(state.borrow().rows.len(), 1);
        button(REVIEW);
        assert!(state.borrow().reviewing);
        check(0);
        assert!(!state.borrow().checked(0));
        button(BACK);
        assert!(!state.borrow().reviewing);
        check(actionable[0]);
        assert_eq!(state.borrow().choices().len(), 1);
        list::select(table, actionable[0]);
        assert!(unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(state.borrow().recycle)
        }
        .as_bool());
        assert!(unsafe { GetWindowTextLengthW(state.borrow().detail) } > 5);
    }
    // A new folder is a scan action, not a return to an empty table.
    state.borrow_mut().change_folder(source.clone());
    assert!(state.borrow().job.is_some());
    assert!(state.borrow().mode == Mode::Smart);
    let deadline = Instant::now() + Duration::from_secs(10);
    while state.borrow().job.is_some() {
        assert!(Instant::now() < deadline);
        unsafe {
            SendMessageW(dialog.0, WM_TIMER, Some(WPARAM(TIMER)), None);
        }
        thread::sleep(Duration::from_millis(8));
    }
    {
        let s = state.borrow();
        assert!(s.results);
        assert_eq!(s.board.page, Page::Select);
        assert_eq!(s.board.group_indices().len(), 2);
        assert!(s.rows.is_empty());
        assert!(s.choices().is_empty());
    }
    state.borrow_mut().toggle_row(0);
    state.borrow_mut().toggle_row(1);
    assert_eq!(state.borrow().choices().len(), 2);
    button(REVIEW);
    assert!(state.borrow().choices().is_empty());
    button(BACK);
    assert_eq!(state.borrow().choices().len(), 2);
    assert_eq!(fs::read(source.join("样本.txt"))?, b"demo");
    {
        let mut s = state.borrow_mut();
        s.batch = true;
        s.board.requested = 2;
        s.recycled = 2;
        s.board.moved = 99;
        s.finish("完成");
        assert_eq!(s.recycled, 2);
        assert_eq!(s.board.page, Page::Done);
        assert!(s.rows.is_empty() && s.other_rows.is_empty() && s.choices().is_empty());
    }
    button(REVIEW);
    assert_eq!(state.borrow().board.page, Page::Done);
    button(BACK);
    assert!(!state.borrow().results);
    // Scroll actual long results, with the selection both on and offscreen.
    {
        let mut s=state.borrow_mut();
        s.board.page=Page::Off;s.reviewing=true;s.results=true;
        s.rows=(0..1500).map(|i|{
            let path=root.join(format!("row-{i:04}.zip"));
            Item{sample:path.clone(),path,kind:"压缩包".into(),advice:"保留压缩包",bytes:1024,count:1,days:18,
                review:Some(scan::skipped_detail("缺少原件".into()))}
        }).collect();
        s.refresh_results();
    }
    let table=state.borrow().table;
    assert_eq!(unsafe{SendMessageW(table,LVM_GETITEMCOUNT,None,None)}.0,1500);
    let start=Instant::now();
    for _ in 0..300 {
        unsafe{SendMessageW(table,WM_VSCROLL,Some(WPARAM(SB_LINEDOWN.0 as usize)),None);}
    }
    let top=unsafe{SendMessageW(table,LVM_GETTOPINDEX,None,None)}.0;
    println!("300 native scroll messages in {:?} on 1500 rows, top={top}",start.elapsed());
    assert!(top>0 && state.borrow().visible_index().is_none());
    assert!(state.borrow().choices().is_empty());
    render(dialog.0,&root,"scrolled.bmp")?;
    // ListView reads the scroll bar's internal SIF_TRACKPOS during an actual
    // drag. A synthetic WM_VSCROLL high word cannot supply it. Drive the same
    // viewport changes in pixels without moving the user's mouse.
    let mut bounds=RECT::default();
    unsafe {
        assert_ne!(SendMessageW(table,LVM_GETITEMRECT,Some(WPARAM(top as usize)),
            Some(LPARAM((&mut bounds as *mut RECT) as isize))).0,0);
    }
    let height=(bounds.bottom-bounds.top) as isize;
    assert!(height>0);
    for pos in [750isize,1190,350,1000,0] {
        unsafe {
            let from=SendMessageW(table,LVM_GETTOPINDEX,None,None).0;
            SendMessageW(table,LVM_SCROLL,None,Some(LPARAM((pos-from)*height)));
            SendMessageW(table,WM_VSCROLL,Some(WPARAM(SB_ENDSCROLL.0 as usize)),None);
            SendMessageW(dialog.0,WM_TIMER,Some(WPARAM(TIMER)),None);
            assert_eq!(SendMessageW(table,LVM_GETTOPINDEX,None,None).0,pos);
        }
        let s=state.borrow();
        assert_eq!(s.visible_index(),(pos==0).then_some(0));
        assert_eq!(s.last_visible,s.visible_index());
        assert!(s.choices().is_empty());
        assert_eq!(unsafe{GetWindowTextLengthW(s.detail)}>0,pos==0);
    }
    button(BACK);
    assert!(state.borrow().job.is_none());
    button(START);
    assert!(state.borrow().job.is_some());
    button(STOP);
    assert!(state.borrow().job.is_none());
    button(CURRENT);
    let flag = state.borrow().job.as_ref().unwrap().cancel.clone();
    button(STOP);
    assert!(flag.load(Ordering::Acquire));
    assert!(state.borrow().job.is_none());
    button(CURRENT);
    let close_flag = state.borrow().job.as_ref().unwrap().cancel.clone();
    drop(dialog);
    assert!(close_flag.load(Ordering::Acquire));
    drop(owner);
    assert_eq!(unsafe { GetForegroundWindow() }, fg);
    assert_eq!(
        fs::read(target.join("debug/deps/payload"))?,
        vec![0u8; 1024]
    );
    assert_eq!(fs::read(venv.join("Scripts/python.exe"))?, b"stub");
    Ok(())
}

// Render only the synthetic test window. No desktop capture or user input.
fn render(window: HWND, root: &std::path::Path, name: &str) -> Result<()> {
    use windows::Win32::Graphics::Gdi::*;
    let mut r = RECT::default();
    unsafe {
        GetWindowRect(window, &mut r)?;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    r = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let n = (w * h * 4) as usize;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: n as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bmp = vec![0u8; 54];
    bmp[0..2].copy_from_slice(b"BM");
    for (i, v) in [
        (2, (54 + n) as u32),
        (10, 54),
        (14, 40),
        (18, w as u32),
        (22, h as u32),
        (34, n as u32),
    ] {
        bmp[i..i + 4].copy_from_slice(&v.to_le_bytes());
    }
    bmp[26] = 1;
    bmp[28] = 32;
    unsafe {
        let mut pixels = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bitmap.into());
        let _ = FillRect(dc, &r, GetSysColorBrush(COLOR_WINDOW));
        SendMessageW(
            window,
            WM_PRINT,
            Some(WPARAM(dc.0 as usize)),
            Some(LPARAM(
                (PRF_NONCLIENT | PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as isize,
            )),
        );
        let _ = GdiFlush();
        bmp.extend_from_slice(std::slice::from_raw_parts(pixels.cast::<u8>(), n));
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
    }
    std::fs::write(root.join(name), bmp)?;
    Ok(())
}

#[test]
#[ignore = "Hidden native Win32 controls with a private example folder. No real drive traversal or recycle."]
fn native_drive_picker_checkboxes_switch_and_confirm_boundary() -> Result<()> {
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let out = PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").unwrap())
        .join(format!("picker-{}", std::process::id()));
    fs::create_dir_all(&out)?;
    let root = demo_path().unwrap();
    assert!(root.join("演示缓存/旧日志/sample.log").is_file());
    let fg = unsafe { GetForegroundWindow() };
    struct Owned(HWND);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
    let owner = Owned(unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("drive test"),
            WS_POPUP,
            -28000,
            -28000,
            300,
            250,
            None,
            None,
            None,
            None,
        )?
    });
    let dialog = Owned(create(
        owner.0,
        pane_input::Identity {
            source: 1,
            tab: 1,
            epoch: 1,
        },
        &out.join("profile.json"),
        None,
        false,
    )?);
    let ticket = unsafe { &*(GetWindowLongPtrW(dialog.0, GWLP_USERDATA) as *const Ticket) };
    let cmd = |id| unsafe { SendMessageW(dialog.0, WM_COMMAND, Some(WPARAM(id)), None) };
    let wait = || {
        let end = Instant::now() + Duration::from_secs(18);
        while ticket.borrow().job.is_some() {
            assert!(Instant::now() < end);
            unsafe {
                SendMessageW(dialog.0, WM_TIMER, Some(WPARAM(TIMER)), None);
            }
            thread::sleep(Duration::from_millis(10));
        }
    };
    {
        let s = ticket.borrow();
        assert!(!s.cards.is_empty());
        assert!(s.job.is_none());
        for d in &s.cards {
            assert!(d.valid());
            assert_eq!(
                controls::drive_id(d),
                FIRST + usize::from(scan::drive::root_letter(&d.root).unwrap() - b'A')
            );
        }
        assert_eq!(
            unsafe { SendMessageW(s.board.list, LVM_GETITEMCOUNT, None, None) }.0 as usize,
            s.cards.len()
        );
    }
    render(dialog.0, &out, "drives.bmp")?;
    cmd(DEMO);
    wait();
    let text = |h| {
        let mut raw = vec![0u16; 1024];
        let n = unsafe { GetWindowTextW(h, &mut raw) } as usize;
        String::from_utf16_lossy(&raw[..n])
    };
    let mark = |i: usize| match category_paint::mark(ticket.borrow().board.list, i) {
        1 => 0,
        2 => 1,
        3 => 2,
        n => panic!("bad state {n}"),
    };
    let enabled =
        |h| unsafe { windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(h) }.as_bool();
    let shown = |h| unsafe { GetWindowLongW(h, GWL_STYLE) as u32 } & WS_VISIBLE.0 != 0;
    {
        let s = ticket.borrow();
        assert_eq!(s.mode, Mode::Example, "{}", s.result_message);
        assert!(s.results);
        assert_eq!(s.board.page, Page::Select);
        assert_eq!(s.choices().len(), 1);
        assert_eq!(s.choices()[0].0.units(), 2);
        assert_eq!(s.board.group_indices().len(), 3);
        assert!(s.rows.is_empty() && s.other_rows.is_empty());
        assert!(s.board.group_name(0).contains("日志"));
        assert!(s.board.group_name(1).contains("ZIP"));
    }
    assert_eq!([mark(0), mark(1), mark(2)], [1, 0, 0]);
    render(dialog.0, &out, "drive-results.bmp")?;
    // An active theme change must not reset the checked categories.
    {
        let s = ticket.borrow_mut();
        let old = s.visual.palette.get();
        s.visual
            .palette
            .set(crate::utility_panel::dialog_palette(true));
        s.apply_theme();
        render(dialog.0, &out, "drive-dark.bmp")?;
        s.visual.palette.set(old);
        s.apply_theme();
    }
    assert_eq!([mark(0), mark(1), mark(2)], [1, 0, 0]);
    assert!(text(ticket.borrow().board.filters[2]).contains("谨慎清理"));
    cmd(board::TAB_MANUAL);
    assert!(ticket.borrow().choices().is_empty());
    assert_eq!([mark(0), mark(1)], [0, 0]);
    assert!(!shown(ticket.borrow().all) && !enabled(ticket.borrow().recycle));
    ticket.borrow_mut().toggle_row(0);
    assert_eq!(ticket.borrow().choices().len(), 2);
    cmd(board::TAB_AUTO);
    assert_eq!(ticket.borrow().choices().len(), 1);
    cmd(board::TAB_ALL);
    assert_eq!(ticket.borrow().choices().len(), 3);
    ticket.borrow_mut().toggle_row(1);
    cmd(ALL);
    assert_eq!([mark(0), mark(1), mark(2)], [0, 0, 0]);
    cmd(ALL);
    assert_eq!([mark(0), mark(1), mark(2)], [1, 0, 0]);
    ticket.borrow_mut().toggle_row(1);
    cmd(ALL);
    assert_eq!([mark(0), mark(1), mark(2)], [0, 1, 0]);
    ticket.borrow_mut().toggle_row(1);
    assert!(ticket.borrow().choices().is_empty());
    assert!(shown(ticket.borrow().recycle) && !enabled(ticket.borrow().recycle));
    ticket.borrow_mut().toggle_row(0);
    assert!(enabled(ticket.borrow().recycle));
    ticket.borrow_mut().open_row(1);
    {
        let s = ticket.borrow();
        assert_eq!(s.rows.len(), 2);
        assert!(s.rows.iter().all(eligible));
        assert!(s.rows.iter().all(|x| x.path.starts_with(&root)));
        assert!(s.rows.iter().all(|x| x.path.extension().unwrap() == "zip"));
        assert!(s.choices().is_empty());
        assert!(!s.checked(0) && !s.checked(1));
        s.set_checkbox(0, 0x2000);
    }
    ticket.borrow().selection_changed();
    assert!(text(ticket.borrow().status).contains("已选 1 项"));
    render(dialog.0, &out, "zip-detail.bmp")?;
    {
        let s = ticket.borrow();
        let items = s.choices();
        assert!(shown(s.recycle) && enabled(s.recycle));
        assert_eq!(items.len(), 1);
        assert!(items[0].0.path().extension().unwrap() == "zip");
        assert_eq!(items[0].0.units(), 1);
    }
    cmd(board::SAVE);
    assert_eq!(ticket.borrow().board.page, Page::Select);
    assert_eq!(mark(1), 2);
    assert_eq!(ticket.borrow().choices().len(), 2);
    ticket.borrow_mut().toggle_row(1);
    assert_eq!(mark(1), 1);
    ticket.borrow_mut().toggle_row(1);
    assert_eq!(mark(1), 0);
    ticket.borrow_mut().open_row(0);
    {
        let s = ticket.borrow();
        assert_eq!(s.rows.len(), 2);
        assert!(s.checked(0) && s.checked(1));
        s.set_checkbox(0, 0x1000);
    }
    cmd(BACK);
    assert_eq!(mark(0), 2);
    assert_eq!(ticket.borrow().choices()[0].0.units(), 1);
    {
        let s = ticket.borrow();
        let a = s.choices();
        let path = a[0].0.path();
        assert!(path.is_file() && path.extension().unwrap() == "log");
        assert!(!path.as_os_str().to_string_lossy().contains('/'));
    }
    ticket.borrow_mut().toggle_row(0);
    assert_eq!(mark(0), 1);
    cmd(REVIEW);
    assert_eq!(ticket.borrow().board.page, Page::Inspect);
    assert!(ticket.borrow().choices().is_empty());
    render(dialog.0, &out, "protected-categories.bmp")?;
    // Opening an explicitly selected chat folder goes straight to the
    // read-only months. Neither group nor detail selection grants consent.
    let chat = out.join("xwechat_files");
    let files = chat.join("wxid_example/msg/file");
    for (month, leaf) in [("2025-03", "清单.pdf"), ("2025-03", "说明.docx"),
        ("2025-02", "照片.jpg"), ("2025-02", "聊天.db")] {
        fs::create_dir_all(files.join(month))?;
        fs::write(files.join(month).join(leaf), b"fixture")?;
    }
    ticket.borrow_mut().change_folder(chat);
    wait();
    {
        let s = ticket.borrow();
        assert_eq!(s.board.page, Page::Inspect);
        assert_eq!(s.board.group_indices().len(), 2);
        assert!(s.board.group_name(0).contains("2025-03"));
        assert!(text(s.summary).contains("3 个文件"));
        assert!(!shown(s.recycle) && s.choices().is_empty());
    }
    render(dialog.0, &out, "monthly-attachments.bmp")?;
    ticket.borrow_mut().open_row(0);
    cmd(ALL);
    {
        let s = ticket.borrow();
        assert_eq!(s.rows.len(), 2);
        assert!(s.rows.iter().all(|r| r.is_attachment() && !eligible(r)));
        assert!(s.choices().is_empty() && !s.checked(0) && !s.checked(1));
        assert!(!shown(s.recycle) && shown(s.location));
    }
    cmd(BACK);
    cmd(BACK);
    {
        let mut state = ticket.borrow_mut();
        let path = out.join("Windows.old");
        let mut review = scan::skipped_detail("由系统评估".into());
        review.inspection = scan::Inspection::Windows;
        state.board.load(vec![Item {
            path: path.clone(), sample: path, kind: "Windows.old".into(), count: 1, days: 0,
            advice: "由系统评估", bytes: 0, review: Some(review),
        }]);
        state.results = true;
        state.show_groups();
        state.show_other();
        state.open_row(0);
        assert_eq!(text(state.location), "打开磁盘清理");
        assert!(!shown(state.recycle));
        assert!(state.choices().is_empty());
    }
    cmd(BACK);
    cmd(BACK);
    cmd(DEMO);
    wait();
    cmd(REVIEW);
    // Simulate a long, initially hidden list. Its first row must be on
    // screen and a scroll away must not leave an actionable stale path.
    {
        let mut s = ticket.borrow_mut();
        let rows = (0..75)
            .map(|index| {
                let p = root.join(format!("长列表-{index:02}.zip"));
                Item {
                    path: p.clone(),
                    sample: p,
                    kind: "压缩包".to_owned(),
                    advice: "保留压缩包",
                    bytes: 1000 - index,
                    days: 12,
                    count: 1,
                    review: Some(scan::skipped_detail("缺少原件".into())),
                }
            })
            .collect();
        s.board.load(rows);
        s.show_groups();
        assert_eq!(s.board.page, Page::Select);
        assert!(shown(s.recycle) && !enabled(s.recycle));
        assert!(shown(s.review) && !shown(s.all));
        assert!(s.choices().is_empty());
        assert!(text(s.subhead).contains("保留"));
        s.show_other();
        assert_eq!(s.board.page, Page::Inspect);
        assert!(!shown(s.recycle));
    }
    ticket.borrow_mut().open_row(0);
    {
        let s = ticket.borrow();
        assert!(s.reviewing && s.rows.iter().all(|r| !eligible(r)));
        assert!(text(s.summary).contains("保留"));
        assert!(!text(s.summary).contains("回收"));
    }
    {
        let s = ticket.borrow();
        assert_eq!(s.visible_index(), Some(0));
        assert!(text(s.detail).contains("长列表-00.zip"));
        unsafe {
            SendMessageW(
                s.table,
                LVM_ENSUREVISIBLE,
                Some(WPARAM(74)),
                Some(LPARAM(0)),
            );
        }
    }
    unsafe {
        SendMessageW(dialog.0, WM_TIMER, Some(WPARAM(TIMER)), None);
    }
    assert!(text(ticket.borrow().detail).is_empty());
    cmd(BACK);
    cmd(BACK);
    cmd(DEMO);
    wait();
    cmd(REVIEW);
    cmd(BACK);
    assert_eq!(ticket.borrow().choices().len(), 1);
    assert_eq!(ticket.borrow().choices()[0].0.units(), 2);
    {
        let mut s = ticket.borrow_mut();
        let disk = s.current_disk.as_ref().unwrap().clone();
        s.board.requested = 2;
        s.board.moved = s.choices()[0].1;
        s.recycled = 2;
        s.batch = true;
        s.before_free = Some(disk.free);
        s.finish("完成");
        s.board.after = s.before_free;
        s.update_panel();
        assert_eq!(s.board.page, Page::Done);
        assert!(s.rows.is_empty() && s.other_rows.is_empty());
        assert!(s.choices().is_empty());
        assert!(text(s.subhead).contains("已回收 2 项"));
        assert_eq!(
            unsafe { SendMessageW(s.table, LVM_GETITEMCOUNT, None, None) }.0,
            0
        );
        assert_eq!(
            unsafe { GetWindowLongW(s.table, GWL_STYLE) as u32 } & WS_VISIBLE.0,
            0
        );
    }
    cmd(REVIEW);
    assert_eq!(ticket.borrow().board.page, Page::Done);
    render(dialog.0, &out, "complete.bmp")?;
    cmd(board::FINISH);
    assert!(!ticket.borrow().results);
    cmd(DEMO);
    wait();
    {
        let mut s = ticket.borrow_mut();
        s.batch = true;
        s.board.requested = 2;
        s.recycled = 1;
        s.failed = 1;
        s.board.issues.push(Item {
            path: root.join("sample.log"),
            sample: root.join("sample.log"),
            count: 1,
            kind: "未回收".into(),
            bytes: 0,
            days: 0,
            advice: "已跳过，请复查",
            review: Some(scan::skipped_detail("文件已变化".into())),
        });
        s.finish("测试跳过");
    }
    cmd(REVIEW);
    {
        let s = ticket.borrow();
        assert_eq!(s.board.page, Page::Issues);
        assert_eq!(s.rows.len(), 1);
        assert!(text(s.summary).contains("跳过"));
        assert!(s.choices().is_empty());
    }
    cmd(BACK);
    assert_eq!(ticket.borrow().board.page, Page::Done);
    cmd(BACK);
    cmd(DEMO);
    let cancelled = ticket.borrow().job.as_ref().unwrap().cancel.clone();
    cmd(STOP);
    assert!(cancelled.load(Ordering::Acquire));
    assert!(ticket.borrow().job.is_none());
    assert!(ticket.borrow().rows.is_empty());
    drop(dialog);
    drop(owner);
    assert_eq!(fg, unsafe { GetForegroundWindow() });
    Ok(())
}
