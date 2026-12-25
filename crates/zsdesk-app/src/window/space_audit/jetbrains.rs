//! Restrict whole-directory recycling to old, recognizable IDE cache leaves.
//! A newer version of a different product or edition is never evidence.
use super::*;

pub(super) const OWNERS: &[&str] = &[
    "idea",
    "pycharm",
    "webstorm",
    "clion",
    "rider",
    "goland",
    "phpstorm",
    "rubymine",
    "datagrip",
    "rustrover",
    "dataspell",
    "jetbrains",
    "fsnotifier",
    "java.",
    "javaw.",
];

fn version(id: &str) -> Option<(&str, (u16, u8))> {
    let (product, v) = id.split_at(id.find(|c: char| c.is_ascii_digit())?);
    if !matches!(
        product,
        "intellijidea"
            | "ideaic"
            | "pycharm"
            | "pycharmce"
            | "clion"
            | "rider"
            | "goland"
            | "phpstorm"
            | "webstorm"
            | "rubymine"
            | "datagrip"
            | "rustrover"
            | "dataspell"
    ) {
        return None;
    }
    let (year, release) = v.split_once('.')?;
    if year.len() != 4 || release.len() != 1 {
        return None;
    }
    let (y, r) = (year.parse().ok()?, release.parse().ok()?);
    ((2020..=2099).contains(&y) && (1..=3).contains(&r)).then_some((product, (y, r)))
}

pub(in super::super) fn old_caches(root: &Path, rules: &Rules) -> Vec<PathBuf> {
    if !allowed(root, rules) || blocked(root, rules) || protected_marker(root) {
        return vec![];
    }
    let Ok(entries) = fs::read_dir(root) else {
        return vec![];
    };
    let mut products = Vec::new();
    for entry in entries.take(256).flatten() {
        let dir = entry.path();
        let id = name(&dir);
        let Some((product, number)) = version(&id) else {
            continue;
        };
        if !eligible_root(root, &dir, rules) || protected_marker(&dir) {
            continue;
        }
        let leaves: Vec<_> = ["caches", "index"]
            .iter()
            .map(|s| dir.join(s))
            .filter(|p| eligible_root(&dir, p, rules) && !protected_marker(p))
            .collect();
        if !leaves.is_empty() {
            products.push((product.to_owned(), number, leaves));
        }
    }
    let mut old = Vec::new();
    for (app, number, paths) in &products {
        if products
            .iter()
            .any(|(other, v, _)| other == app && v > number)
        {
            old.extend(paths.iter().cloned());
        }
    }
    old
}

pub(super) fn still_old(dir: &Path, rules: &Rules) -> bool {
    dir.parent()
        .and_then(Path::parent)
        .is_some_and(|root| old_caches(root, rules).iter().any(|p| key(p) == key(dir)))
}

pub(super) fn cache_entry(rel: &Path, folder: bool) -> bool {
    let n = name(rel);
    if review::pinned_file(rel)
        || database(rel)
        || matches!(
            n.as_str(),
            "localhistory"
                | "local history"
                | "plugins"
                | "settings"
                | "config"
                | "scratches"
                | "shelf"
                | "projects"
                | "workspace"
                | "src"
        )
    {
        return false;
    }
    if folder {
        return !n.starts_with('.');
    }
    matches!(
        n.rsplit_once('.').map(|(_, ext)| ext),
        Some(
            "dat"
                | "bin"
                | "idx"
                | "index"
                | "cache"
                | "len"
                | "values"
                | "keys"
                | "map"
                | "keystream"
                | "keystream_i"
                | "storage"
                | "tab"
                | "hash"
                | "k"
                | "v"
        )
    )
}
