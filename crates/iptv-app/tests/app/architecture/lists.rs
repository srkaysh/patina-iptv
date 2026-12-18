//! Checked-in boundary records and their update mechanisms.

use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::LazyLock;

use super::{BTreeMap, BTreeSet, Path};

const BLESS: &str = "IPTV_ARCHITECTURE_BLESS";

fn read<const N: usize>(
    data: &'static str,
    key_columns: usize,
) -> impl Iterator<Item = [&'static str; N]> {
    let lines: Vec<_> = data.lines().collect();
    assert!(
        lines.windows(2).all(|pair| pair[0] < pair[1]),
        "data must be strictly sorted"
    );
    let mut keys = BTreeSet::new();
    lines.into_iter().map(move |line| {
        let columns: Vec<_> = line.split('\t').collect();
        let row: [_; N] = columns
            .try_into()
            .unwrap_or_else(|_| panic!("expected {N} tab-separated columns in {line:?}"));
        assert!(
            keys.insert(row[..key_columns].to_vec()),
            "duplicate data key in {line:?}"
        );
        row
    })
}

fn count(value: &str) -> usize {
    value
        .parse()
        .unwrap_or_else(|_| panic!("expected a non-negative count, got {value:?}"))
}

macro_rules! list {
    ($name:ident, $path:literal, $keys:literal, $item:ty, $columns:pat => $value:expr) => {
        pub(super) static $name: LazyLock<Vec<$item>> = LazyLock::new(|| {
            read(
                include_str!(concat!("../architecture-data/", $path, ".tsv")),
                $keys,
            )
            .map(|$columns| $value)
            .collect()
        });
    };
}

type Name = &'static str;
type Limit = (Name, usize);
list!(TEST_STABILITY, "test-stability", 1, Limit, [name, n] => (name, count(n)));

list!(REMOVED_UI_STRUCTS, "removed-ui-structs", 1, Name, [name] => name);
list!(SHELL_STATICS, "shell-statics", 2, (Name, Name, Name), [file, name, reason] => (file, name, reason));
list!(PLATFORM_CFG_OUTSIDE_HOST, "platform-cfg-outside-host", 1, Name, [name] => name);
list!(CROSS_SCREEN_IMPORTS, "cross-screen-imports", 2, (Name, Name), [from, to] => (from, to));
list!(IMPORT_VALUES_OUTSIDE_HOST, "import-values-outside-host", 1, Name, [name] => name);
list!(IMPORT_FETCH_EXCEPTIONS, "import-fetch-exceptions", 1, Name, [name] => name);
list!(KIT_WIRING_SERVICES, "kit-wiring-services", 1, Name, [name] => name);
list!(CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS, "converted-store-public-fn-exceptions", 1, Limit, [name, n] => (name, count(n)));
list!(WINDOW_STORES_OUTSIDE_SHELL_AND_ROOT, "window-stores-outside-shell-and-root", 1, Name, [name] => name);
list!(RAW_SPAWN_SITES, "raw-spawn-sites", 1, (Name, usize, Name), [file, n, reason] => (file, count(n), reason));
list!(STORE_ROOT_OPERATION_EDGES, "store-root-operation-edges", 2, (Name, Name), [caller, operation] => (caller, operation));
list!(SHARED_TEST_HOOKS, "shared-test-hooks", 2, (Name, Name, Name, Name), [file, name, owner, reason] => (file, name, owner, reason));

pub(super) fn is_blessing() -> bool {
    std::env::var_os(BLESS).is_some_and(|value| value == "1")
}

pub(super) fn write_rows(
    name: &str,
    before: impl IntoIterator<Item = String>,
    after: impl IntoIterator<Item = String>,
) {
    assert!(is_blessing(), "updating data requires {BLESS}=1");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = crate_root.join("tests/app/architecture-data");
    let target = crate_root.join("../../target");
    fs::create_dir_all(&target).unwrap();
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(target.join("architecture-bless.lock"))
        .unwrap();
    lock.lock().expect("lock architecture data before updating");

    let path = root.join(format!("{name}.tsv"));
    let current = fs::read_to_string(&path).expect("read current baseline under the lock");
    let expected: BTreeSet<_> = before.into_iter().collect();
    assert!(
        current.lines().eq(expected.iter().map(String::as_str)),
        "{name} changed on disk; rebuild the architecture harness before blessing again"
    );

    let mut replacement = tempfile::NamedTempFile::new_in(&root).unwrap();
    let rows: BTreeSet<_> = after.into_iter().collect();
    for row in rows {
        writeln!(replacement, "{row}").unwrap();
    }
    replacement
        .persist(path)
        .expect("replace the architecture data");
}

/// Refresh a mechanical inventory. Use `bless_rows` for reviewed exceptions.
pub(super) fn bless_inventory<T: Ord>(
    name: &str,
    expected: &BTreeSet<T>,
    found: &BTreeSet<T>,
    row: impl Fn(&T) -> String,
) -> bool {
    if !is_blessing() || found == expected {
        return false;
    }
    write_rows(name, expected.iter().map(&row), found.iter().map(&row));
    true
}

pub(super) fn bless_rows<T: Ord + std::fmt::Debug>(
    name: &str,
    expected: &BTreeSet<T>,
    found: &BTreeSet<T>,
    row: impl Fn(&T) -> String,
) -> bool {
    if !is_blessing() || found == expected {
        return false;
    }
    let added: Vec<_> = found.difference(expected).collect();
    assert!(added.is_empty(), "{name} cannot bless new rows: {added:?}");
    write_rows(name, expected.iter().map(&row), found.iter().map(&row));
    true
}

pub(super) fn bless_counts<K: Ord + Display>(
    name: &str,
    expected: &BTreeMap<K, usize>,
    found: &BTreeMap<K, usize>,
    remove_missing: bool,
) -> bool {
    if !is_blessing() || found == expected {
        return false;
    }
    assert!(
        remove_missing || found.keys().eq(expected.keys()),
        "{name} tree names changed"
    );
    for (key, count) in found {
        assert!(
            expected.get(key).is_some_and(|previous| count <= previous),
            "{name} cannot bless an increase or a new row for {key} ({count})"
        );
    }
    let row = |(key, count): (&K, &usize)| format!("{key}\t{count}");
    write_rows(name, expected.iter().map(row), found.iter().map(row));
    true
}
