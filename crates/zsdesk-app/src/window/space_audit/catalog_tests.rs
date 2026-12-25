use super::*;

#[test]
fn system_maintenance_produces_only_readonly_estimates() {
    let f = Fixture::new();
    for p in ["Windows/SoftwareDistribution/Download/hash/package.cab",
        "Windows/ServiceProfiles/NetworkService/AppData/Local/Microsoft/Windows/DeliveryOptimization/Cache/part/data",
        "ProgramData/Microsoft/Windows/WER/ReportQueue/Event/Report.wer",
        "Windows.old/Users/old/private.docx", "Windows/System32/DriverStore/FileRepository/old.sys",
        "cache/thumbcache_256.db", "cache/messages.db"] {
        f.put(p, 30);
    }
    let mut disk = f.volume.clone();
    disk.root = f.root.clone();
    disk.system = true;
    let windows = f.root.join("Windows");
    let mut rows = vec![];
    let mut rules = Rules::default();
    assert!(discovery::system_files(
        &disk,
        Some(windows.clone()),
        &rules,
        &AtomicBool::new(false),
        &mut Stats::default(),
        &mut |e| {
            if let Event::Hit(row) = e {
                rows.push(row);
            }
            true
        }
    ));
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows
        .iter()
        .all(|r| r.windows_cleanup() && r.review.as_ref().unwrap().action.is_none()));
    let old = rows
        .iter()
        .find(|r| r.path.ends_with("Windows.old"))
        .unwrap();
    assert_eq!(old.bytes, 0);
    assert_eq!(old.sample, old.path);
    rules.protect.push(key(&windows));
    rules.exclude.push(key(&f.root.join("Windows.old")));
    assert!(discovery::system_files(
        &disk,
        Some(windows),
        &rules,
        &AtomicBool::new(false),
        &mut Stats::default(),
        &mut |_| panic!("protected paths")
    ));
    let row = f.find(&f.rule(Filter::Icon)).unwrap();
    assert!(row.review.unwrap().action.is_none());
    assert_eq!(row.count, 1);
    assert!(row.sample.ends_with("thumbcache_256.db"));
}

fn smart_items(path: &Path, rules: &Rules) -> Vec<Item> {
    let mut hits = Vec::new();
    let mut done = 0;
    smart(path, rules, &AtomicBool::new(false), &mut |event| {
        match event {
            Event::Hit(row) => hits.push(row),
            Event::Done(_) => done += 1,
            _ => {}
        }
        true
    })
    .unwrap();
    assert_eq!(done, 1);
    hits
}

#[test]
fn attachment_picker_uses_month_and_type_and_never_issues_a_plan() {
    let f = Fixture::new();
    for (storage, files, app) in [
        ("WeChat Files", "wxid_a/FileStorage/File", "微信 3.x"),
        ("xwechat_files", "wxid_b/msg/file", "微信 4.x"),
        ("WXWork", "1001/Cache/File", "企业微信"),
        ("Tencent Files", "1002/nt_qq/nt_data/File", "QQ"),
        ("DingTalk Files", "received", "钉钉"),
        ("Feishu", "Downloads", "飞书"),
    ] {
        let prefix = format!("{storage}/{files}");
        for leaf in [
            "2025-02/a.pdf",
            "2025-02/b.docx",
            "202502/A.JPG",
            "2025-03/demo.mp4",
            "2025-02/Msg.db",
            "2025-02/Msg.db-wal",
            "2025-02/a.sqlite3-shm",
            "2025-02/LEVELDB/000014.log",
            "2025-02/db_storage/f.jpg",
            "2025-02/index.ldb",
            "2025-02/skip/.zsdesk-keep",
            "2025-02/skip/photo.jpg",
            "2025-02/private/b.pdf",
        ] {
            f.put(&format!("{prefix}/{leaf}"), 2);
        }
        let mut rules = Rules::default();
        rules
            .protect
            .push(key(&f.root.join(&prefix).join("2025-02/private")));
        let dir = f.root.join(storage);
        let result = smart_items(&dir, &rules);
        assert_eq!(result.len(), 3, "{app}: {result:?}");
        assert!(result.iter().all(|x| x.is_attachment()
            && x.kind.starts_with(app)
            && x.review.as_ref().unwrap().action.is_none()));
        assert_eq!(result.iter().map(|x| x.count).sum::<u64>(), 4);
        assert!(result
            .iter()
            .any(|x| x.kind.ends_with("2025-02 · 文件") && x.count == 2));
        assert!(result
            .iter()
            .any(|x| x.kind.ends_with("2025-02 · 图片") && x.count == 1));
        assert!(result
            .iter()
            .any(|x| x.kind.ends_with("2025-03 · 视频") && x.count == 1));
        assert!(!review::safe_root(&dir.join(files), &rules));
        rules.exclude.push(key(&dir));
        assert!(smart_items(&dir, &rules).is_empty());
    }
}

#[test]
fn selected_drive_respects_chat_containers_and_relocated_storage() {
    let f = Fixture::new();
    let dir = "relocated/xwechat_files";
    f.put(
        &format!("{dir}/wxid_1/msg/attach/hash/2024-11/Img/img.dat"),
        3,
    );
    let file = f.put(&format!("{dir}/wxid_1/msg/file/without-month.zip"), 3);
    f.put(&format!("{dir}/wxid_1/db_storage/message/message.db"), 3);
    let expected =
        crate::quick_search::details::date(fs::metadata(file).unwrap().last_write_time());
    let mut rules = Rules::default();
    rules.roots = vec![f.root.join("relocated"), f.root.join(dir)];
    let mut hits = Vec::new();
    assert!(chat::scan(
        &f.root,
        &rules,
        &AtomicBool::new(false),
        &mut Stats::default(),
        &mut |e| {
            if let Event::Hit(x) = e {
                hits.push(x);
            }
            true
        }
    ));
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(hits.iter().any(|x| x.kind.ends_with("2024-11 · 图片")));
    assert!(hits.iter().any(|x| x.kind.contains(&expected[..7])));
    assert_eq!(hits.iter().map(|x| x.count).sum::<u64>(), 2);
    assert!(!chat::scan(
        &f.root,
        &rules,
        &AtomicBool::new(true),
        &mut Stats::default(),
        &mut |_| panic!()
    ));
}

#[test]
fn catalog_limits_chat_and_media_to_explicit_appdata_locations() {
    let f = Fixture::new();
    let base = f.root.join("roam");
    for rel in [
        "Tencent/WeChat",
        "Tencent/xwechat",
        "Tencent/WXWork",
        "Tencent/QQ",
        "DingTalk",
        "Feishu",
    ] {
        for sub in [
            "log/session.log",
            "Cache/Cache_Data/f_abc123",
            "db_storage/log/data.log",
            "log/msg.db.log",
            "log/leveldb/000111.log",
            "msg/file/old.log",
            "update/readme.txt",
        ] {
            f.put(&format!("roam/{rel}/{sub}"), 42);
        }
    }
    let extra = catalog::extra_rules(&f.root, &Rules::default(), None, Some(&base));
    for (rel, process) in [
        ("Tencent/WeChat", "wechat.exe"),
        ("Tencent/xwechat", "weixin.exe"),
        ("Tencent/WXWork", "wxwork.exe"),
        ("Tencent/QQ", "qq.exe"),
        ("DingTalk", "dingtalk.exe"),
        ("Feishu", "feishu.exe"),
    ] {
        let root = base.join(rel);
        let known = extra
            .iter()
            .filter(|r| r.root.starts_with(&root))
            .collect::<Vec<_>>();
        assert!(known.iter().any(|r| r.kind == Filter::Setup));
        assert!(known.iter().all(|r| r.extended
            && matches!(r.kind, Filter::Web | Filter::Log | Filter::Setup)
            && busy(r, Some(&HashSet::from([process.into()])))));
        let hits: Vec<_> = known.into_iter().filter_map(|r| f.find(r)).collect();
        assert_eq!(hits.len(), 2, "{rel}: {hits:?}");
        assert!(hits.iter().all(|r| r.count == 1
            && r.review
                .as_ref()
                .unwrap()
                .action
                .as_ref()
                .is_some_and(|a| !a.suggested())));
    }
    assert!(catalog::chat_process("weixin.exe.321.dmp"));
    assert!(catalog::chat_process("qq.exe.256.dmp"));
}

#[test]
fn media_and_developer_filters_never_match_projects_or_new_files() {
    for (kind, allowed, denied) in [
        (Filter::AdobeMedia, "sequence.CFA", "sequence.prproj"),
        (Filter::AdobeMedia, "sequence.pek", "sequence.mp4"),
        (Filter::ObsLog, "2025-09-05 20-01-12.txt", "recording.txt"),
        (
            Filter::ObsCrash,
            "Crash 2025-09-05 20-01-12.txt",
            "notes.txt",
        ),
        (Filter::GradleLog, "daemon-383.out.log", "settings.gradle"),
        (Filter::NugetHttp, "nupkg_sample.1.0.dat", "mydata.dat"),
    ] {
        let f = Fixture::new();
        let wanted = f.put(&format!("cache/{allowed}"), 44);
        f.put(&format!("cache/{denied}"), 44);
        f.put(&format!("cache/new/{allowed}"), 1);
        f.put(&format!("cache/Drafts/{allowed}"), 44);
        let row = f.find(&f.rule(kind)).unwrap();
        let a = row.review.unwrap().action.unwrap();
        assert_eq!(a.units(), 1);
        assert_eq!(a.path(), wanted);
        assert!(!a.suggested());
    }
}

#[test]
fn cad_and_database_files_cannot_be_selected_by_general_comparisons() {
    let f = Fixture::new();
    for ext in ["bak", "SV$", "ac$", "db", "sqlite", "db-wal", "db-shm"] {
        for i in 1..=5 {
            let p = f.put(&format!("drawings/bridge-v{i}.{ext}"), 45);
            assert!(open_file(&p, true).is_err());
        }
    }
    let rows = smart_items(&f.root.join("drawings"), &Rules::default());
    assert_eq!(rows.len(), 15);
    assert!(rows.iter().all(|r| matches!(
        &r.review,
        Some(Review {
            action: None,
            inspection: Inspection::CadRecovery,
            ..
        })
    )));
    for path in ["Windows.old/Users/A", "DriverStore/FileRepository"] {
        f.put(&format!("{path}/duplicate.zip"), 30);
        assert!(!review::safe_root(&f.root.join(path), &Rules::default()));
    }
}

#[test]
fn project_cache_actions_need_real_markers_at_scan_and_confirmation() {
    for (kind, folder, leaf, first, second) in [
        (
            Filter::DotNet,
            "obj",
            "Debug/net9.0/a.csproj.CoreCompileInputs.cache",
            "obj/project.assets.json",
            "obj/project.nuget.cache",
        ),
        (
            Filter::CMake,
            "CMakeFiles",
            "CMakeConfigureLog.yaml",
            "CMakeCache.txt",
            "CMakeFiles/cmake.check_cache",
        ),
    ] {
        let f = Fixture::new();
        let mut rule = f.rule(kind);
        rule.root = f.root.join(folder);
        let target = f.put(&format!("{folder}/{leaf}"), 44);
        f.put(&format!("{folder}/output.dll"), 44);
        f.put(first, 44);
        assert!(f.find(&rule).is_none());
        let marker = f.put(second, 44);
        let a = f.find(&rule).unwrap().review.unwrap().action.unwrap();
        assert!(!a.suggested());
        assert_eq!(a.path(), target);
        let plan = review::plan_for_test(&a).unwrap();
        fs::remove_file(marker).unwrap();
        let result = apply_plan(
            &plan,
            &f.root.join("profile.json"),
            &AtomicBool::new(false),
            |_| panic!("lost proof"),
            |_, _| {},
        );
        assert_eq!((result.0, result.1), (0, 1));
    }
}

#[test]
fn jetbrains_compares_only_identical_editions_and_excludes_local_history() {
    let f = Fixture::new();
    for folder in [
        "IdeaIC2024.3/caches",
        "IdeaIC2024.3/index",
        "IdeaIC2024.3/LocalHistory",
        "IntelliJIdea2025.1/caches",
        "PyCharm2025.1/caches",
        "IdeaIC2026.1-EAP/caches",
    ] {
        f.put(&format!("JetBrains/{folder}/a.dat"), 60);
    }
    let root = f.root.join("JetBrains");
    let rules = Rules::default();
    assert!(jetbrains::old_caches(&root, &rules).is_empty());
    f.put("JetBrains/IdeaIC2025.1/caches/test.dat", 3);
    let caches = jetbrains::old_caches(&root, &rules);
    assert_eq!(caches.len(), 2);
    assert!(caches
        .iter()
        .all(|p| p.starts_with(root.join("IdeaIC2024.3"))));
    assert!(!jetbrains::cache_entry(Path::new("LocalHistory"), true));
    assert!(!jetbrains::cache_entry(Path::new("notes.docx"), false));
    assert!(!jetbrains::cache_entry(Path::new("x.db"), false));
    f.put("JetBrains/IdeaIC2025.1/.zsdesk-keep", 0);
    assert!(!jetbrains::still_old(&caches[0], &rules));
}
