---
verified_at_commit: 99206dd03
verified_at_date: 2026-12-29
anchors: [collision_fold, encoded_collision_key, win32_trimmed, same_place, starts_with_collision, Excluded::matches, ExclusionEvidence, RealPath::contains, MatchedBy, command_name_key, windows_stored_components, firmlink_toggle, reserved_device_refusal]
---

# Name identity

**ral judges an exclusion under the coarsest identity any filesystem may give a name and an allowance under the name as stored; the collision key is chosen to be at least as coarse as every fold it is claimed for below.** The rule and its argument are [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]]; where it sits in the tables is [[design/authority-tables|authority-tables]].

## Two readings

- **An allowance holds by position, names as stored** (`RealPath::contains`). A name that folded would over-grant on every case-sensitive volume, a grant on `Work` admitting `work`; held as stored it errs only towards refusing.
- **An exclusion matches by position under the collision key or by object identity** (`Excluded::matches` over its `ExclusionEvidence`). Under-merging is the hole, since the create of a spelling the key missed slips through; over-merging refuses a sibling nobody meant. Each polarity takes the identity whose error is a refusal.
- The key is applied per path component, so no fold crosses a component boundary: `/w/secretsx` is not within `/w/Secrets`.
- Across layers the split carries on: exclusions join and allowances meet by stored name, so two layers that spell one directory differently grant it to neither.
- An existing name is already spelled as stored: `realpath(3)` and `F_GETPATH` return the directory's spelling on macOS, the walk spells each component as stored (`getattrlistat`), and Windows reads each step's name from the handle it just opened. Linux keeps the name as asked, which a casefolded directory may store otherwise. An absent name keeps the spelling it was written in everywhere, and that is the write an exclusion exists to stop: `echo key > .ENV` against an absent denied `.env`.

## How each filesystem folds names

- **APFS** takes two names for one exactly when they agree under canonical caseless matching, `NFD(casefold(NFD(s)))`: `ß≡ss`, `ß≡ẞ`, `ſ≡s`, Kelvin `K≡k`, `ﬁ≡fi`, `σ≡ς`, `µ≡μ`, angstrom `Å≡Å` and NFC≡NFD merge; `ı/i`, `ı/I`, `İ/i` and fullwidth `Ａ/a` stay distinct. Case-sensitive APFS merges canonical equivalents only. The volume answers case sensitivity per path, and only for what exists.
- **Seatbelt** matches `literal`, `subpath` and `regex` under that same equivalence on every volume, for absent and existing names alike, and folds allows too. On a case-sensitive volume an allow on `Work` therefore also admits `work` to a child, and SBPL has no exact match to say otherwise.
- **NTFS** upcases each UTF-16 unit through the volume's `$UpCase` table and does not normalise. The table keeps `ı` apart from `I`, so `fıle` and `FILE` are two names.
- **ZFS** upcases by Unicode 5.0's simple uppercase, then normalises as the dataset says; both are fixed at creation. `casesensitivity=insensitive` or `mixed` sends `ı` to `I`; `normalization=formKC` or `formKD` merges compatibility equivalents (fullwidth `Ａ≡A`, `𝐚≡a`, no-break space ≡ space).
- **ext4 and f2fs casefold** is NFD plus casefold, per directory, and drops Unicode's default-ignorable characters: with a zero-width space or a variation selector in it a name is the same name. HFS+ skips a set of them too. Case-insensitivity belongs to the volume, not the OS: a synod Linux guest reads APFS and NTFS shares, and APFS has a case-sensitive variant.
- **A name that is not UTF-8** is its own key, but for the dots and blanks at its end. No filesystem folds one, and two distinct non-Unicode names decode to one replacement-character string, so every identity compares names as the host encodes them, never lossily.
- **FAT and exFAT** strip the end of a name: Linux its dots, so `secret.` is `secret`, the BSD driver and Win32 its blanks too. The key drops both on every volume. An existing file is held by its identity whatever the spelling, so this is for the name that is absent, as `.ENV` is.
- **Windows 8.3 short names** are an alias, not a fold: `SECRET~1.TXT` names `secretfile.txt`, and no key closes it. The walk reads each step's normalized long name from the handle and checks it against the parent's own path; a name it cannot check refuses the access. A short spelling can make an allowance miss, a refusal, but a deny miss, an admission, so the walk names the object instead of folding.

## The collision key

**The collision key is identifier caseless matching (Unicode D147) of the uppercase image of the compatibility decomposition, less the dots and blanks at its end**, `trim(NFKD(casefold(NFKD(casefold(NFD(upper(NFKD(drop(name)))))))))` with `drop` taking out the default-ignorable characters, through ICU4X, one Unicode version for every step. `trim` comes last, since `…` decomposes to dots and a dropped character may stand after one. `collision_fold` computes it on a UTF-8 name, `encoded_collision_key` on a name as its host encodes it, and `starts_with_collision` compares two paths key by key.

- It is at least as coarse as case-insensitive APFS and Seatbelt, NTFS, Linux casefold, FAT and ZFS under every setting. It is not claimed for HFS+, whose old case table is its own, and an alias (an 8.3 name) is no fold. Where a volume is finer, down to byte-exact ext4 and case-sensitive APFS, it over-merges, which is a refusal.
- NFKD comes first because `𝚤` decomposes to `ı`, which ZFS upcases, yet has no uppercase of its own. NFKC_Casefold misses `ı≡I`; `lower(upper(·))` without casefold misses `ß≡ẞ`.
- An ASCII name's key is its lowercase, trimmed, and a non-ASCII character whose key is ASCII (`K`, `ſ`, `ﬁ`, `Ａ`) lands on that same lowercase, so the ASCII fast path is exact.
- It is for refusals. Where to take two names for one lets something pass, a finer relation is asked. The search for the other hard links of a denied file on Windows compares names as stored, since a link that the key took for the file itself would stay open. Windows's check that a held folder still has its name compares as Windows compares the names of its list (`same_place`): a denied name that was absent may have been made in another case, and any other name the list would miss.
- Unicode promises that a newer table never splits a class of assigned characters that an older one merged by case or normal form. It promises no such thing of the default-ignorable set. The set here (Unicode 18) holds all that Linux drops (Unicode 12.1), which must be seen again whenever the Unicode crates are updated.
- A command name's key is `command_name_key`: the host's name key under the collision key. On Windows it lower-cases ASCII, trims the end as Win32 does and strips a trailing executable extension (`com`, `exe`, `bat`, `cmd`), so `bash.exe` meets `` deny: [run: [`name bash]] ``. A veto folds so that the guard agrees with Seatbelt's veto regex, which folds.
- The fold is neither a `cfg` nor a question put to the filesystem. A `cfg` would give one grant three meanings; `pathconf(_PC_CASE_SENSITIVE)` and `FileCaseSensitiveInformation` answer per directory and only for what exists, a same-uid writer can create the tail with the other flag after the query, and Linux has no query for virtiofs or 9p. The key is not stored in a grant path's `real`, which is rendered into bwrap destinations, Seatbelt rules and the Windows list.

## What each backend does with it

- **The guard** speaks both readings, and a refusal says which way the exclusion matched (`MatchedBy`): `/w/.ENV is excluded by /w/.env, a name that some filesystem takes for the same; a deny holds under every spelling`.
- **macOS** renders an excluded path once, under its stored name: Seatbelt already matches canonically caseless, and on APFS the classes the key adds beyond it are distinct objects. A name veto is rendered as written and as keyed, since Seatbelt keeps apart some names that the key joins (`kapı`, `kapi`) and the guard refuses both.
- **Linux and Windows** hold an existing exclusion under every spelling already: a bwrap mask is mounted over whatever object the volume's lookup finds, Landlock rules are by descriptor, and Windows compares its list's names without case. An absent exclusion reaches no Linux mask ([[internals/holding-a-deny|holding-a-deny]]).
- **The over-deny is accepted.** On a case-sensitive volume a distinct `secrets` beside a denied `Secrets` is refused in process and not by the Linux kernel. The guard also refuses `ｓｅｃｒｅｔｓ` and `secrets.` beside a denied `secrets`, though most volumes keep them apart: the volume is not asked, as above. The other refusals that ask whether two names may be one take the same key, on every system alike: `> log 2> log.` where neither file is there, as `> log 2> LOG`, and a folder `work.` shared beside `work`.
- **Seatbelt's allow side over-grants** across case on a case-sensitive volume. On an OpenZFS volume under macOS a child can create an absent denied name spelled with `ı` or a compatibility form ([[design/sandbox-limits|sandbox-limits]]).

## Windows paths

- `/` and `\` are alike; a `\\?\` verbatim prefix is stripped in either slash spelling; a verbatim UNC head folds to `\server\share`; drive letters fold. A `//?/`-spelled access must meet a `\\?\`- or plain-spelled exclusion, though real Windows honours only the backslash form, so the matcher holds the separators interchangeable.
- The allow side keeps stored case: `windows_stored_components` compares directory entries as stored and folds only the drive letter, so an allow on `Work` cannot reach a distinct `work`. Display abbreviation still folds ASCII case.
- The platform's rules are a `PathRules` parameter, never a `cfg!` read, so each table is exercised on every host.
- A DOS reserved device name (`NUL`, `CON`, `PRN`, `AUX`, `COM1`-`COM9`, `LPT1`-`LPT9`, with a superscript `¹ ² ³` read as a digit; any case, any extension, trailing dots and blanks trimmed) is refused before any region, since it names no object to judge (`reserved_device_refusal`). The discard device is `/dev/null`, or exactly `\\.\NUL` in either slash spelling and any case.

## Firmlinks and the root

- macOS firmlinks make `/tmp` and `/private/tmp` one directory. Containment folds the alias table it shares with the canonicaliser (`firmlink_toggle`), because under Seatbelt `realpath(3)` can fail on `/tmp` itself and a grant authored in one spelling must cover an access in the other. An allowance and an exclusion over two spellings of one directory meet as Both, and the exclusion wins.
- The root `/` is minted, never walked: `realpath("/")` answers the current drive on Windows. It is the universal prefix on every host. The bare root is one separator alone under the host's rules, `/`, and `\` too under Windows rules; under POSIX rules `\` is a relative file name and must not widen to every path.

## See also

[[design/authority-tables|authority-tables]], [[invariants/grants-judge-objects|grants-judge-objects]], [[internals/path-judgment|path-judgment]], [[internals/seatbelt-profile|seatbelt-profile]], [[map/core/path|map: path]].
