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

    /// `key` bound under `guard`, an empty one being none.
    fn binding(key: &str, guard: &str) -> KeyBinding {
        KeyBinding {
            key: key.into(),
            chords: parse_key_notation(key).unwrap(),
            guard: (!guard.is_empty()).then(|| regex::Regex::new(guard).unwrap()),
        }
    }

    /// A router of plugins with one binding each: `(plugin, key, guard)`.
    fn router(entries: &[(&str, &str, &str)]) -> KeyRouter {
        let mut router = KeyRouter::default();
        for &(plugin, key, guard) in entries {
            router.admit(plugin, vec![binding(key, guard)]);
        }
        router
    }

    /// A guard reads the text left of the cursor only, and declines an
    /// out-of-range offset.
    #[test]
    fn guard_allows_matches_left_of_cursor() {
        let re = regex::Regex::new(r"\S\s+\S*\*\*$").unwrap();
        for (line, pos, allows) in [
            ("cd **", 5, true),
            ("cd **x", 5, true),
            ("**", 2, false),
            ("cd ", 3, false),
            ("cd **", 100, false),
        ] {
            assert_eq!(guard_allows(Some(&re), line, pos), allows, "{line:?}");
        }
        assert!(guard_allows(None, "anything", 0));
    }

    /// The first plugin in load order whose whole sequence is the key's and
    /// whose guard allows; failing any, the built-in tail.
    #[test]
    fn a_key_goes_to_the_first_plugin_whose_guard_allows() {
        let router = router(&[
            ("a", "tab", "^git "),
            ("b", "tab", r"\*\*$"),
            ("c", "ctrl-x ctrl-t", ""),
        ]);
        for (key, line, claimant) in [
            ("tab", "git **", Some("a")),
            ("tab", "cd **", Some("b")),
            ("tab", "ls ", None),
            ("ctrl-x ctrl-t", "", Some("c")),
            ("ctrl-x", "", None),
            ("ctrl-x ctrl-t ctrl-f", "", None),
        ] {
            let chords = parse_key_notation(key).unwrap();
            let entry = router.resolve(&chords, line, line.len());
            assert_eq!(entry.map(|e| e.plugin.as_str()), claimant, "{key} {line:?}");
        }
        // rustyline takes one handler a sequence.
        assert_eq!(
            router.bound_keys(),
            ["tab", "ctrl-x ctrl-t"].map(|key| parse_key_notation(key).unwrap())
        );
    }

    #[test]
    fn a_plugins_bindings_are_numbered_within_its_manifest() {
        let mut router = router(&[("a", "ctrl-t", "")]);
        router.admit("b", vec![binding("tab", ""), binding("f5", "")]);
        let numbered: Vec<_> = (router.entries.iter())
            .map(|e| (e.plugin.as_str(), e.binding_idx))
            .collect();
        assert_eq!(numbered, [("a", 0), ("b", 0), ("b", 1)]);
    }

    /// An unguarded entry kills what comes after it on its own sequence, and
    /// whatever extends that sequence, loaded before it or after.
    #[test]
    fn dead_entries_are_those_an_unguarded_one_always_forestalls() {
        for (entries, dead) in [
            (
                &[
                    ("a", "ctrl-t", ""),
                    ("b", "ctrl-t", "x"),
                    ("c", "tab", "y"),
                    ("d", "tab", "z"),
                ][..],
                &[("b", "a")][..],
            ),
            (
                &[
                    ("a", "ctrl-x ctrl-f ctrl-t", ""),
                    ("b", "ctrl-x ctrl-f", ""),
                    ("c", "ctrl-x ctrl-f ctrl-u", "y"),
                ],
                &[("a", "b"), ("c", "b")],
            ),
            (
                &[
                    ("a", "ctrl-x ctrl-f", "x"),
                    ("b", "ctrl-x ctrl-f ctrl-t", ""),
                ],
                &[],
            ),
        ] {
            let router = router(entries);
            let found: Vec<_> = (router.dead_entries().into_iter())
                .map(|(dead, by)| (dead.plugin.as_str(), by.plugin.as_str()))
                .collect();
            assert_eq!(found, dead);
        }
    }
}
