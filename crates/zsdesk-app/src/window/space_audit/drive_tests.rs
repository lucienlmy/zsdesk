use super::*;
use std::time::Duration;
#[path = "catalog_tests.rs"]
mod catalog_tests;
#[test]
fn added_web_cache_rules_are_scoped_and_keep_live_apps_and_documents() {
    let f=Fixture::new();
    let mut rule=f.rule(Filter::Web);
    rule.owners=&["figma.","figma_agent"];
    assert!(busy(&rule,Some(&HashSet::from(["figma.exe".into()]))));
    assert!(busy(&rule,None));
    assert!(!busy(&rule,Some(&HashSet::new())));
    assert!(web_name("0ac2b523c21fb802_0"));
    for file in ["model.blend","Cookies","design.fig","Local Storage","project.max","index.html","data_1.docx"]{
        assert!(!web_name(file));
    }
}
#[test]
fn extended_apps_are_off_by_default_and_never_preselected() {
    let f=Fixture::new();
    let profile=f.root.join("explorer-session.json");
    assert!(!super::super::extended_apps(&profile));
    fs::write(f.root.join("cleanup-extended-apps.json"),b"true").unwrap();
    assert!(super::super::extended_apps(&profile));
    let mut rule=f.rule(Filter::Log);
    rule.extended=true;
    f.put("cache/session.log.1",30);
    let row=f.find(&rule).unwrap();
    let action=row.review.unwrap().action.unwrap();
    assert!(!action.suggested()&&action.maintenance());
    let plan=review::plan_for_test(&action).unwrap();
    fs::write(f.root.join("cleanup-extended-apps.json"),b"false").unwrap();
    assert!(!super::super::extended_apps(&profile));
    let outcome=apply_plan(&plan,&profile,&AtomicBool::new(false),|_|panic!("rule disabled"),|_,_|{});
    assert_eq!((outcome.0,outcome.1),(0,1));
    assert!(outcome.2.unwrap().contains("规则已关闭"));
}
struct Fixture {
    root: PathBuf,
    volume: Disk,
}
impl Fixture {
    fn new() -> Self {
        use std::sync::atomic::AtomicUsize;
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let root = env::temp_dir().join(format!(
            "disk-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let volume = volume_tag(&root).unwrap();
        assert!(volume.valid());
        Self { root, volume }
    }
    fn put(&self, name: &str, age: u64) -> PathBuf {
        let p = self.root.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"fixture content").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(age * 86400 + 120))
            .unwrap();
        p
    }
    fn rule(&self, kind: Filter) -> Rule {
        Rule {
            extended:false,
            root: self.root.join("cache"),
            label: "test",
            kind,
            owners: &[],
            depth: 2,
        }
    }
    fn find(&self, rule: &Rule) -> Option<Item> {
        inventory(
            rule,
            &self.root,
            &self.volume,
            &Rules::default(),
            Some(&HashSet::new()),
            &AtomicBool::new(false),
            &mut Stats::default(),
            &mut 1000,
        )
    }
    fn plan(&self) -> Arc<Plan> {
        let item = self.find(&self.rule(Filter::Log)).unwrap();
        let action = item.review.unwrap().action.unwrap();
        assert!(action.suggested());
        review::plan_for_test(&action).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.root.parent() == Some(env::temp_dir().as_path())
            && name(&self.root).starts_with(&format!("disk-{}-", std::process::id()))
            && plain_dir(&self.root)
        {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}
#[test]
fn only_real_letter_roots_can_start_drive_jobs() {
    assert_eq!(root_letter(Path::new(r"e:\")), Some(b'E'));
    for n in [
        r"C:",
        r"C:\temp",
        r"C:\..",
        r"\\server\share\",
        r"\\?\C:\",
        "/",
        "C",
        "1:\\",
    ] {
        assert!(root_letter(Path::new(n)).is_none(), "{n}");
    }
    assert!(!local(Path::new(r"C:\")));
    assert!(!inside(Path::new(r"E:\"), Path::new(r"C:\tmp\one")));
    assert!(!inside(Path::new(r"E:\work"), Path::new(r"E:\work2\other")));
    assert!(!inside(Path::new(r"E:\"), Path::new(r"E:\temp\..\oops")));
    assert!(!inside(Path::new(r"E:\"), Path::new(r"E:\name:data")));
}
#[test]
fn identity_must_include_the_volume_and_not_just_a_letter() {
    let f = Fixture::new();
    let mut wrong = f.volume.clone();
    wrong.serial ^= 1;
    assert!(!wrong.valid());
    wrong = f.volume.clone();
    wrong.guid.push(33);
    assert!(!wrong.valid());
}
#[test]
fn scans_only_the_selected_volume_and_excludes_protected_roots() {
    let f = Fixture::new();
    let mut r = Rules::default();
    let temp = f.put("cache/a.log", 45);
    let rule = f.rule(Filter::Log);
    assert!(eligible_root(&f.root, &rule.root, &r));
    r.protect.push(key(&rule.root));
    assert!(!eligible_root(&f.root, &rule.root, &r));
    r.protect.clear();
    r.exclude.push(key(&rule.root));
    assert!(!valid_parent(&f.root, &rule, &temp, &r));
    for name in [
        "云盘",
        "方案",
        "资料",
        "备份",
        "OneDrive",
        ".git",
        "WPS Cloud Files",
        "recovery",
    ] {
        let p = f.put(&format!("{name}/a.log"), 40);
        assert!(!eligible_root(&f.root, p.parent().unwrap(), &r), "{name}");
    }
}
#[test]
fn process_query_fails_closed_for_unknown_owners() {
    let f = Fixture::new();
    let mut r = f.rule(Filter::Web);
    r.owners = &["chrome."];
    assert!(busy(&r, None));
    assert!(busy(&r, Some(&HashSet::from(["chrome.exe".into()]))));
    assert!(!busy(&r, Some(&HashSet::from(["mychrome.exe".into()]))));
    let all = catalog::processes().unwrap();
    assert!(all.contains(&name(&env::current_exe().unwrap())));
}
#[test]
fn exact_file_rules_exclude_documents_fresh_files_links_and_custom_markers() {
    let f = Fixture::new();
    f.put("cache/good.tmp", 8);
    f.put("cache/new.tmp", 6);
    f.put("cache/~doc.tmp", 29);
    f.put("cache/user.docx.tmp", 30);
    f.put("cache/旧文件.docx", 99);
    let linked = f.put("cache/linked.tmp", 10);
    fs::hard_link(linked, f.root.join("kept.txt")).unwrap();
    let row = f.find(&f.rule(Filter::Temporary)).unwrap();
    assert_eq!(row.count, 1);
    assert!(row.sample.ends_with("good.tmp"));
    assert_eq!(row.review.unwrap().action.unwrap().units(), 1);
    f.put("cache/.zsdesk-keep", 0);
    assert!(f.find(&f.rule(Filter::Temporary)).is_none());
}
#[test]
fn known_cache_files_only_and_no_preselection_in_a_mixed_or_running_cache() {
    let f = Fixture::new();
    let spec = f.rule(Filter::Web);
    f.put("cache/1234567890abcdef_0", 31);
    assert!(f.find(&spec).unwrap().review.unwrap().action.is_some());
    f.put("cache/notes.txt", 35);
    assert!(f.find(&spec).unwrap().review.unwrap().action.is_none());
    assert!(web_name("f_0123ab"));
    assert!(!web_name("cookies"));
    assert!(!web_name("f_xxxxxx"));
}
#[test]
fn rotated_logs_and_sparse_cache_names_are_strict() {
    for log in [
        "agent.log",
        "agent.log.2",
        "agent.log.018.gz",
        "agent.log.old",
    ] {
        assert!(rotated_log(log));
    }
    for log in [
        "report.log.docx",
        "report.log.1.zip",
        "x.log.1234",
        "x.log.",
    ] {
        assert!(!rotated_log(log));
    }
    assert!(web_name("abc0123456789def_s"));
    assert!(!web_name("abc0123456789def_save"));
}
#[test]
fn only_old_minidumps_are_optional_and_revalidated() {
    let f = Fixture::new();
    let spec = f.rule(Filter::Dump);
    f.put("cache/renamed.dmp", 45);
    for (name, days) in [("old.dmp", 31), ("new.dmp", 5)] {
        let path = f.put(&format!("cache/{name}"), days);
        let mut bytes = [0u8; 64];
        bytes[..4].copy_from_slice(b"MDMP");
        fs::write(&path, bytes).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(days * 86400 + 120))
            .unwrap();
    }
    let action = f.find(&spec).unwrap().review.unwrap().action.unwrap();
    assert_eq!(action.units(), 1);
    assert!(!action.suggested() && action.path().ends_with("old.dmp"));
    let plan = review::plan_for_test(&action).unwrap();
    fs::write(action.path(), b"changed after scan").unwrap();
    let result = apply_plan(
        &plan,
        &f.root.join("profile.json"),
        &AtomicBool::new(false),
        |_| panic!("changed dump"),
        |_, _| {},
    );
    assert_eq!(result.0, 0);
}
#[test]
fn changed_and_added_files_are_not_recycled() {
    let f = Fixture::new();
    let p = f.put("cache/a.log", 30);
    let b = f.put("cache/b.log", 18);
    let plan = f.plan();
    assert_eq!(plan.files.len(), 2);
    fs::write(&p, b"modified").unwrap();
    f.put("cache/later.log", 50);
    let mut calls = Vec::new();
    let (ok, skip, _, moved) = apply_plan(
        &plan,
        &f.root.join("profile.json"),
        &AtomicBool::new(false),
        |p| {
            calls.push(p.to_owned());
            Ok(())
        },
        |_, _| {},
    );
    assert_eq!((ok, skip), (1, 1));
    assert_eq!(moved, 15);
    assert_eq!(calls, [b]);
    assert!(p.exists());
}
#[test]
fn new_protection_file_or_rules_blocks_pending_batch() {
    let f = Fixture::new();
    f.put("cache/old.log", 28);
    let plan = f.plan();
    let profile = f.root.join("profile.json");
    let execute = || {
        apply_plan(
            &plan,
            &profile,
            &AtomicBool::new(false),
            |_| panic!("protected file"),
            |_, _| {},
        )
    };
    fs::write(
        f.root.join("cleanup-rules.json"),
        serde_json::to_vec(&serde_json::json!({"version":1,"protect":[f.root.join("cache")]}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(execute().1, 1);
    fs::write(f.root.join("cleanup-rules.json"), "{}").unwrap();
    f.put("cache/.zsdesk-keep", 0);
    assert_eq!(execute().1, 1);
}
#[test]
fn cancellation_never_sends_a_second_file() {
    let f = Fixture::new();
    f.put("cache/a.log", 30);
    f.put("cache/b.log", 30);
    let plan = f.plan();
    let stop = AtomicBool::new(false);
    let mut calls = 0;
    let result = apply_plan(
        &plan,
        &f.root.join("profile.json"),
        &stop,
        |_| {
            calls += 1;
            stop.store(true, Ordering::Release);
            Ok(())
        },
        |_, _| {},
    );
    assert_eq!((calls, result.0, result.1), (1, 1, 1));
}
#[test]
fn volume_jobs_reuse_all_three_file_comparisons() {
    let f = Fixture::new();
    let folder = f.root.join("files");
    let p = f.put("files/a-v1.txt", 18);
    for i in 2..=4 {
        f.put(&format!("files/a-v{i}.txt"), 18);
    }
    let mut stages = Vec::new();
    let mut hits = Vec::new();
    super::super::smart_roots(
        &f.root,
        &Rules::default(),
        Some(&[folder]),
        &AtomicBool::new(false),
        &mut |event| {
            match event {
                Event::Hit(x) if x.review.as_ref().is_some_and(|v| v.action.is_some()) => {
                    hits.push(x.path)
                }
                Event::Stage(m) => stages.push(m),
                _ => {}
            }
            true
        },
    )
    .unwrap();
    assert_eq!(stages, [Mode::Zip, Mode::Versions, Mode::Duplicates]);
    assert_eq!(hits, [p]);
}

#[test]
fn tiers_distinguish_mixed_age_web_payloads_from_automatic_candidates() {
    let f = Fixture::new();
    f.put("cache/1234567890abcdef_0", 30);
    f.put("cache/index", 31);
    f.put("cache/abcdef1234567890_0", 2);
    let spec = f.rule(Filter::Web);
    let action = f.find(&spec).unwrap().review.unwrap().action.unwrap();
    assert!(!action.suggested() && action.maintenance() && action.caution().is_some());
    assert_eq!(action.units(), 1);
    assert!(action.path().ends_with("1234567890abcdef_0"));
    let mut busy_spec = spec.clone();
    busy_spec.owners = &["chrome."];
    let item = inventory(
        &busy_spec,
        &f.root,
        &f.volume,
        &Rules::default(),
        Some(&HashSet::from(["chrome.exe".into()])),
        &AtomicBool::new(false),
        &mut Stats::default(),
        &mut 100,
    )
    .unwrap();
    assert!(item.review.unwrap().action.is_none());
}
#[test]
fn cautious_shader_only_known_names_and_old_unlocked_files() {
    let f = Fixture::new();
    let good = f.put("DXCache/aabbccdd00112233.nvph", 12);
    f.put("DXCache/notes.nvph", 25);
    f.put("DXCache/bbccddeeff112233.nvph", 1);
    let mut spec = f.rule(Filter::Shaders);
    spec.root = f.root.join("DXCache");
    let item = f.find(&spec).unwrap();
    let action = item.review.unwrap().action.unwrap();
    assert_eq!(action.path(), good);
    assert_eq!(action.units(), 1);
    assert!(!action.suggested());
    let plan = review::plan_for_test(&action).unwrap();
    let mut visited = 0;
    let result = apply_plan(
        &plan,
        &f.root.join("profile.json"),
        &AtomicBool::new(false),
        |p| {
            assert_eq!(p, good);
            visited += 1;
            Ok(())
        },
        |_, _| {},
    );
    assert_eq!((visited, result.0, result.1), (1, 1, 0));
    f.put("DXCache/.zsdesk-keep", 0);
    assert!(f.find(&spec).is_none());
    assert_eq!(
        apply_plan(
            &plan,
            &f.root.join("profile.json"),
            &AtomicBool::new(false),
            |_| panic!(),
            |_, _| {}
        )
        .1,
        1
    );
}
#[test]
fn vs_packages_require_allowlisted_component_and_valid_header() {
    let f = Fixture::new();
    let good = f.put("cache/Microsoft.VC.0123456789abcdef0123/part.vsix", 5);
    let spec = f.rule(Filter::VsPackage);
    assert!(vs_payload(&spec.root, &good));
    assert!(f.find(&spec).is_none());
    assert!(!vs_payload(
        &spec.root,
        &spec.root.join("random.0123456789abcdef0123/document.msi")
    ));
    assert!(!vs_payload(&spec.root, &good.with_extension("zip")));
    fs::write(&good, b"PK\x03\x04payload").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&good)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 86400))
        .unwrap();
    let a = f.find(&spec).unwrap().review.unwrap().action.unwrap();
    assert!(!a.suggested() && a.caution().unwrap().contains("Visual Studio"));
    let plan = review::plan_for_test(&a).unwrap();
    assert_eq!(
        apply_plan(
            &plan,
            &f.root.join("profile.json"),
            &AtomicBool::new(false),
            |_| panic!(),
            |_, _| {}
        )
        .1,
        1
    );
}
