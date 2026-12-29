use super::{Access, Policy};
use crate::authority::policy::{FsAllow, FsOp, FsRules, GrantPath};
use crate::path::{Excluded, GrantSpelling, RealPath, Subject, Trace};
use crate::test_helper::Tree;
use std::path::Path;

fn place(tree: &Tree, name: &str) -> RealPath {
    RealPath::unwalked_for_test(tree.path(name))
}

fn key(tree: &Tree, name: &str) -> String {
    format!(r"\\?\{}", tree.at(name))
}

/// xorshift64.
fn below(state: &mut u64, bound: u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state % bound
}

/// A name two to four deep, in lower case.
fn name(state: &mut u64) -> String {
    (0..2 + below(state, 3))
        .map(|_| ["/a", "/b"][usize::from(below(state, 2) == 1)])
        .collect()
}

fn names(state: &mut u64) -> Vec<String> {
    (0..below(state, 4)).map(|_| name(state)).collect()
}

/// ral's table for one op, as a layer of a grant makes it.
fn table<'a>(
    tree: &Tree,
    allows: impl Iterator<Item = &'a String>,
    denies: impl Iterator<Item = &'a String>,
) -> FsRules {
    let spelled = |name: &String| GrantSpelling::new(&tree.at(name));
    FsRules::new(
        allows.map(|name| {
            let walked = GrantPath::<Trace>::walk(spelled(name));
            FsAllow::Prefix(walked.expect("a prefix walks"))
        }),
        denies.map(|name| GrantPath::<Excluded>::walk(spelled(name)).expect("an exclusion walks")),
    )
}

/// The word of the longest listed path that covers `place`, names compared
/// without case.
fn judged(policy: &Policy, place: &RealPath) -> Option<Access> {
    let folded = |path: &Path| {
        (path.components())
            .map(|part| part.as_os_str().to_ascii_lowercase())
            .collect::<Vec<_>>()
    };
    let place = folded(place.as_path());
    (policy.paths.iter())
        .filter_map(|(key, &access)| {
            let path = key.strip_prefix(r"\\?\").expect("a verbatim key");
            let at = folded(Path::new(path));
            place.starts_with(&at).then_some((at.len(), access))
        })
        .max_by_key(|&(depth, _)| depth)
        .map(|(_, access)| access)
}

#[test]
fn the_list_says_what_the_rules_say() {
    let tree = Tree::nowhere();
    let mut state = 0x9e37_79b9_7f4a_7c15;
    let mut met = Vec::new();
    for _ in 0..500 {
        let (read, write) = (names(&mut state), names(&mut state));
        let denied: Vec<(FsOp, String)> = (names(&mut state).into_iter())
            .map(|name| match below(&mut state, 3) {
                0 => (FsOp::Write, name),
                1 => (FsOp::Read, name),
                _ => (FsOp::Read, name.to_ascii_uppercase()),
            })
            .collect();
        let places = |names: &[String]| -> Vec<RealPath> {
            names.iter().map(|name| place(&tree, name)).collect()
        };
        let exclusions: Vec<_> = (denied.iter())
            .map(|(op, name)| (*op, place(&tree, name)))
            .collect();
        let policy = Policy::new(&places(&read), &places(&write), &exclusions, None, false)
            .expect("a test tree is UTF-8");
        let taken = |op| {
            (denied.iter())
                .filter(move |&&(from, _)| from <= op)
                .map(|(_, name)| name)
        };
        let reading = table(&tree, read.iter().chain(&write), taken(FsOp::Read));
        let writing = table(&tree, write.iter(), taken(FsOp::Write));
        for _ in 0..20 {
            let at = place(&tree, &name(&mut state));
            let admits = |rules: &FsRules| rules.admits(Subject::Position(&at)).is_ok();
            let ral = if admits(&writing) {
                Access::Writable
            } else if admits(&reading) {
                Access::Readable
            } else {
                Access::Denied
            };
            let said = judged(&policy, &at);
            assert_eq!(
                said.unwrap_or(Access::Denied),
                ral,
                "{at:?}: read {read:?}, write {write:?}, denied {denied:?}"
            );
            met.push(said);
        }
    }
    let words = [Access::Writable, Access::Readable, Access::Denied];
    for word in words.map(Some).into_iter().chain([None]) {
        assert!(met.contains(&word), "never met {word:?}");
    }
}

#[test]
fn a_write_denial_in_another_case_gives_less() {
    let tree = Tree::nowhere();
    let denied = [(FsOp::Write, place(&tree, "/n/A"))];
    let policy = Policy::new(&[], &[place(&tree, "/n/a")], &denied, None, false).unwrap();
    assert_eq!(policy.paths[&key(&tree, "/n/a")], Access::Readable);
    assert_eq!(policy.paths[&key(&tree, "/n/A")], Access::Denied);
}

#[test]
fn a_listed_folder_is_listed_only_where_nothing_else_is_said() {
    let tree = Tree::nowhere();
    let (above, folder) = (place(&tree, "/n"), place(&tree, "/n/l"));
    let word = |write: &[RealPath], denied: &[(FsOp, RealPath)]| {
        let policy = Policy::new(&[], write, denied, Some(&folder), false).unwrap();
        policy.paths[&key(&tree, "/n/l")]
    };
    let above_of = std::slice::from_ref(&above);
    assert_eq!(word(&[], &[]), Access::Listed);
    assert_eq!(word(above_of, &[]), Access::Writable);
    assert_eq!(word(&[], &[(FsOp::Write, above.clone())]), Access::Listed);
    assert_eq!(
        word(above_of, &[(FsOp::Read, above.clone())]),
        Access::Denied
    );
}

fn u16_at(bytes: &[u8], at: usize) -> usize {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()).into()
}

/// The object that the offset at `at` points to.
fn follow(bytes: &[u8], at: usize) -> usize {
    at + u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// Where field `index` of the table at `table` lies, if present.
fn field(bytes: &[u8], table: usize, index: usize) -> Option<usize> {
    let back = u32::from_le_bytes(bytes[table..table + 4].try_into().unwrap());
    let vtable = table - back as usize;
    let entry = 4 + 2 * index;
    let offset = (entry < u16_at(bytes, vtable)).then(|| u16_at(bytes, vtable + entry))?;
    (offset != 0).then_some(table + offset)
}

fn string(bytes: &[u8], at: usize) -> &str {
    let text = follow(bytes, at);
    let length = follow(bytes, text) - text;
    std::str::from_utf8(&bytes[text + 4..text + 4 + length]).unwrap()
}

fn strings(bytes: &[u8], at: usize) -> Vec<&str> {
    let vector = follow(bytes, at);
    let count = follow(bytes, vector) - vector;
    (0..count)
        .map(|index| string(bytes, vector + 4 + 4 * index))
        .collect()
}

#[test]
fn the_bytes_read_back() {
    let tree = Tree::nowhere();
    let at = |name| place(&tree, name);
    let denied = [(FsOp::Read, at("/n/d"))];
    let full = Policy::new(
        &[at("/n/r")],
        &[at("/n/w")],
        &denied,
        Some(&at("/n/l")),
        true,
    );
    let empty = Policy::new(&[], &[], &[], None, false);
    for (policy, names) in [
        (
            full,
            [Some("/n/w"), Some("/n/r"), Some("/n/d"), Some("/n/l")],
        ),
        (empty, [None; 4]),
    ] {
        let mut policy = policy.unwrap();
        policy.clipboard_shut = policy.online;
        let bytes = policy.encode();
        assert_eq!(&bytes[4..8], b"PSEC");
        let root = follow(&bytes, 0);
        let version = field(&bytes, root, 0).unwrap();
        assert_eq!(bytes[version..version + 4], [1, 0, 1, 0]);
        let ui = field(&bytes, root, 3).unwrap();
        assert_eq!(ui % 8, 0);
        let shut = if policy.clipboard_shut { 2u64 } else { 0 };
        assert_eq!(bytes[ui..ui + 8], shut.to_le_bytes());
        assert_eq!(
            field(&bytes, root, 1).map(|at| string(&bytes, at)),
            (policy.online).then_some("internetClient,privateNetworkClientServer")
        );
        assert_eq!(field(&bytes, root, 2), None);
        for (index, name) in [4, 5, 6, 8].into_iter().zip(names) {
            let path = name.map(|name| key(&tree, name));
            assert_eq!(
                field(&bytes, root, index).map(|at| strings(&bytes, at)),
                path.as_deref().map(|path| vec![path])
            );
        }
        let network = follow(&bytes, field(&bytes, root, 7).unwrap());
        assert_eq!(field(&bytes, network, 0), None);
        let egress = follow(&bytes, field(&bytes, network, 1).unwrap());
        assert_eq!(
            field(&bytes, egress, 0).map(|at| bytes[at]),
            policy.online.then_some(1)
        );
    }
}
