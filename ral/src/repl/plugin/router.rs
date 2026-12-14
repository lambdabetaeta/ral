//! Frontend-neutral keybinding dispatch: one ordered table, one resolution
//! rule, consumed by every editor backend.
//!
//! The table holds plugin keybindings in plugin load order (manifest order
//! within a plugin), and only grows: plugins install once, at boot.  Dispatch
//! is the first entry whose chord sequence matches the keys pressed and whose
//! guard allows; when no entry claims it the editor's built-in action runs.
//! Several guarded bindings on one sequence therefore compose as an ordered
//! pattern match with the built-in as the final arm.
//!
//! Each backend realizes the built-in natively: rustyline by returning `None`
//! from its conditional handler (its run-the-default protocol).
//! Precedence is decided here, once, so it cannot vary by frontend.
//! Resolution is pure host-side work (chord equality, one regex match) —
//! safe inside editor callbacks, where the evaluator must never run.

use crate::protocol::keys::KeyChord;
use crate::protocol::manifest::KeyBinding;

/// True when `guard` permits the binding to claim the key: no guard, or
/// the regex matches the text left of the cursor.  `pos` is a byte offset
/// on a char boundary; a malformed offset declines defensively.
fn guard_allows(guard: Option<&regex::Regex>, line: &str, pos: usize) -> bool {
    match guard {
        None => true,
        Some(g) => line.get(..pos).is_some_and(|l| g.is_match(l)),
    }
}

/// One dispatch-table entry: binding `binding_idx` of `plugin`'s manifest.
/// `(plugin, binding_idx)` names the handler the editor runs once the entry
/// claims a key.
pub(in crate::repl) struct RouterEntry {
    pub(in crate::repl) plugin: String,
    pub(in crate::repl) binding_idx: usize,
    pub(in crate::repl) binding: KeyBinding,
}

/// The ordered dispatch table, extended by each plugin the host admits
/// ([`PluginRuntime::admit`](super::PluginRuntime::admit)).
#[derive(Default)]
pub(in crate::repl) struct KeyRouter {
    entries: Vec<RouterEntry>,
}

impl KeyRouter {
    /// Append `plugin`'s bindings, in manifest order.
    pub(in crate::repl) fn admit(&mut self, plugin: &str, bindings: Vec<KeyBinding>) {
        self.entries.extend(
            bindings
                .into_iter()
                .enumerate()
                .map(|(binding_idx, binding)| RouterEntry {
                    plugin: plugin.to_owned(),
                    binding_idx,
                    binding,
                }),
        );
    }

    /// First entry whose chord sequence is `chords` and whose guard allows;
    /// `None` leaves the key to the editor's built-in action.  `pos` is a byte
    /// offset into `line`.
    pub(in crate::repl) fn resolve(
        &self,
        chords: &[KeyChord],
        line: &str,
        pos: usize,
    ) -> Option<&RouterEntry> {
        self.entries.iter().find(|e| {
            e.binding.chords == chords && guard_allows(e.binding.guard.as_ref(), line, pos)
        })
    }

    /// The distinct bound sequences in table order — rustyline registers one
    /// conditional handler per sequence, so same-sequence entries never fight
    /// over a binding.
    pub(in crate::repl) fn bound_keys(&self) -> Vec<Vec<KeyChord>> {
        let mut out: Vec<Vec<KeyChord>> = Vec::new();
        for e in &self.entries {
            if !out.contains(&e.binding.chords) {
                out.push(e.binding.chords.clone());
            }
        }
        out
    }

    /// Entries that can never fire, paired with their blocker, for the
    /// load-time shadow lint.  An unguarded entry blocks every later entry on
    /// its sequence, and every entry whose sequence it is a proper prefix of
    /// wherever it sits: rustyline consults a bound prefix before reading on.
    pub(in crate::repl) fn dead_entries(&self) -> Vec<(&RouterEntry, &RouterEntry)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                self.entries
                    .iter()
                    .enumerate()
                    .find(|&(j, b)| {
                        b.binding.guard.is_none()
                            && e.binding.chords.starts_with(&b.binding.chords)
                            && (j < i || b.binding.chords.len() < e.binding.chords.len())
                    })
                    .map(|(_, b)| (e, b))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::keys::parse_key_notation;

    fn binding(key: &str, guard: Option<&str>) -> KeyBinding {
        KeyBinding {
            key: key.into(),
            chords: parse_key_notation(key).expect("test key parses"),
            guard: guard.map(|g| regex::Regex::new(g).expect("test guard compiles")),
        }
    }

    fn entry(plugin: &str, bi: usize, key: &str, guard: Option<&str>) -> RouterEntry {
        RouterEntry {
            plugin: plugin.into(),
            binding_idx: bi,
            binding: binding(key, guard),
        }
    }

    /// The identity of the entry `key` resolves to.
    fn claimant<'r>(
        router: &'r KeyRouter,
        key: &str,
        line: &str,
        pos: usize,
    ) -> Option<(&'r str, usize)> {
        router
            .resolve(&parse_key_notation(key).unwrap(), line, pos)
            .map(|e| (e.plugin.as_str(), e.binding_idx))
    }

    /// `guard_allows`: no guard always allows; a guard matches against the
    /// text left of the cursor only, and an out-of-range offset declines
    /// defensively rather than panicking.
    #[test]
    fn guard_allows_matches_left_of_cursor() {
        assert!(guard_allows(None, "anything", 0));

        let re = regex::Regex::new(r"\S\s+\S*\*\*$").unwrap();
        assert!(guard_allows(Some(&re), "cd **", "cd **".len()));
        assert!(!guard_allows(Some(&re), "**", "**".len()));
        assert!(!guard_allows(Some(&re), "foo**", "foo**".len()));
        assert!(!guard_allows(Some(&re), "cd ", "cd ".len()));

        assert!(!guard_allows(Some(&re), "cd **", 100));
    }

    /// Plugins append in load order, and a plugin's bindings in manifest
    /// order, each remembering its index within its own manifest.
    #[test]
    fn admit_appends_across_plugins_in_load_order() {
        let mut router = KeyRouter::default();
        router.admit(
            "a",
            vec![binding("ctrl-t", None), binding("tab", Some("x"))],
        );
        router.admit("b", vec![binding("ctrl-r", None)]);
        router.admit("c", vec![]);
        router.admit("d", vec![binding("f5", None)]);
        let table: Vec<(&str, usize, &str)> = router
            .entries
            .iter()
            .map(|e| (e.plugin.as_str(), e.binding_idx, e.binding.key.as_str()))
            .collect();
        assert_eq!(
            table,
            [
                ("a", 0, "ctrl-t"),
                ("a", 1, "tab"),
                ("b", 0, "ctrl-r"),
                ("d", 0, "f5")
            ]
        );
    }

    /// Dispatch is the first entry whose chords match and whose guard
    /// allows: guarded same-sequence entries compose as an ordered pattern
    /// match, and no match leaves the key to the built-in tail.
    #[test]
    fn resolve_takes_the_first_allowing_entry_else_none() {
        let router = KeyRouter {
            entries: vec![
                entry("a", 0, "tab", Some(r"^git ")),
                entry("b", 0, "tab", Some(r"\*\*$")),
            ],
        };
        assert_eq!(claimant(&router, "tab", "git st", 6), Some(("a", 0)));
        assert_eq!(claimant(&router, "tab", "cd **", 5), Some(("b", 0)));
        assert_eq!(claimant(&router, "tab", "ls ", 3), None);
    }

    /// A sequence resolves as a whole: neither its prefix nor a longer
    /// sequence reaches its entry.
    #[test]
    fn resolve_matches_whole_sequences() {
        let router = KeyRouter {
            entries: vec![
                entry("a", 0, "ctrl-x ctrl-t", None),
                entry("b", 0, "ctrl-x ctrl-f", None),
            ],
        };
        let at = |key| claimant(&router, key, "", 0);
        assert_eq!(at("ctrl-x ctrl-t"), Some(("a", 0)));
        assert_eq!(at("ctrl-x ctrl-f"), Some(("b", 0)));
        assert_eq!(at("ctrl-x"), None);
        assert_eq!(at("ctrl-x ctrl-t ctrl-f"), None);
    }

    /// `bound_keys` yields each sequence once, in first-appearance order —
    /// rustyline registers exactly one handler per sequence.
    #[test]
    fn bound_keys_dedupes_in_order() {
        let router = KeyRouter {
            entries: vec![
                entry("a", 0, "tab", Some("x")),
                entry("b", 0, "ctrl-t", None),
                entry("c", 0, "tab", Some("y")),
                entry("d", 0, "ctrl-x ctrl-f", None),
            ],
        };
        assert_eq!(
            router.bound_keys(),
            ["tab", "ctrl-t", "ctrl-x ctrl-f"].map(|k| parse_key_notation(k).unwrap())
        );
    }

    /// A binding behind an earlier unguarded entry on the same sequence is
    /// dead; guarded predecessors kill nothing.
    #[test]
    fn dead_entries_flags_bindings_behind_unguarded() {
        let router = KeyRouter {
            entries: vec![
                entry("a", 0, "ctrl-t", None),
                entry("b", 0, "ctrl-t", Some("x")),
                entry("c", 0, "tab", Some("y")),
                entry("d", 0, "tab", Some("z")),
            ],
        };
        let dead: Vec<(&str, &str)> = router
            .dead_entries()
            .into_iter()
            .map(|(dead, blocker)| (dead.plugin.as_str(), blocker.plugin.as_str()))
            .collect();
        assert_eq!(dead, vec![("b", "a")]);
    }

    /// An unguarded entry on a proper prefix kills every longer sequence,
    /// whether it loads before or after; a guarded prefix kills nothing.
    #[test]
    fn dead_entries_flags_sequences_behind_an_unguarded_prefix() {
        let dead = |router: &KeyRouter| -> Vec<(String, String)> {
            router
                .dead_entries()
                .into_iter()
                .map(|(dead, blocker)| (dead.plugin.clone(), blocker.plugin.clone()))
                .collect()
        };
        let router = KeyRouter {
            entries: vec![
                entry("a", 0, "ctrl-x ctrl-f ctrl-t", None),
                entry("b", 0, "ctrl-x ctrl-f", None),
                entry("c", 0, "ctrl-x ctrl-f ctrl-u", Some("y")),
            ],
        };
        assert_eq!(
            dead(&router),
            vec![
                ("a".to_string(), "b".to_string()),
                ("c".to_string(), "b".to_string())
            ]
        );
        let router = KeyRouter {
            entries: vec![
                entry("a", 0, "ctrl-x ctrl-f", Some("x")),
                entry("b", 0, "ctrl-x ctrl-f ctrl-t", None),
            ],
        };
        assert_eq!(dead(&router), vec![]);
    }
}
