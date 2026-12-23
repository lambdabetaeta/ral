//! Typed exemptions for path operations (see `lint/site.rs`).

use crate::site::Site;

/// Callers own audit cards for model requests. Host-only `crate::own`
/// operations emit none.
#[derive(Clone, Copy)]
pub(in crate::path) enum Surface {
    /// Exclusive creation beneath the held parent; refuses a newly present leaf.
    Create,
    /// Atomic `>` commit: renames the staged sibling within the held parent.
    #[cfg(unix)]
    Publish,
    /// Opens the held leaf, or verifies its recorded identity after an open
    /// by name beneath the held parent.
    Reopen,
    /// Exclusive creation of a sibling beneath the held parent for atomic `>`.
    Stage,
}

impl Site for Surface {}

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(in crate::path) enum Silent {
    /// The host-side size probe of its own scratch and log trees (`tree::bytes`).
    /// It raises no card: no grant judges these resource-accounting reads;
    /// model traversals use the grant's read region instead.
    OwnTreeRegion,
    /// Lexical parent of a spelling.
    SpelledParent,
    /// Last name of a spelling.
    SpelledName,
    /// Lexical parent, with `.` for an empty parent.
    ParentOrCwd,
    /// Detects a doubled Windows separator that `std::path` cannot parse as a prefix.
    UnparsedHead,
    /// Slash-joined key for a spelling relative to a root.
    RelativeKey,
    /// The UTF-8 check itself.  The text is the path's native spelling, lifted
    /// back unchanged, so a name no string can hold is refused where it
    /// enters.  A conversion, not an access.
    Utf8,
    /// The `basename` helper the ban names: a string's final component, read
    /// lexically, and the whole string where that name is not UTF-8.  It opens
    /// no object.
    Basename,
    /// An extension read lexically off a string's final name, and a `str`
    /// again since it is a slice of one.  It opens no object.
    Extension,
    /// The proper ancestors of a string, a lexical walk up the name: nothing
    /// is resolved and no object is opened.
    #[cfg(target_os = "macos")]
    ProperAncestors,
    /// Probes each ancestor of the cwd for a `.git` entry at session start,
    /// before any grant governs.  It is ral's own repository discovery, not a
    /// name the model gave, and a stat by name opens nothing, so it raises no
    /// card.
    GitRoot,
    /// The spellings from a work tree's root, already found, down to the cwd:
    /// a lexical read of names that opens no object.
    GitWorkTreeChain,
    /// Lifts path text from git metadata for lexical anchoring.
    GitPointer,
    /// Asks whether the `.git` entry that session-start discovery found is a
    /// directory or a pointer file.  It is ral's own repository discovery, not
    /// a name the model gave, so it raises no card.
    GitDotGit,
    /// `PATHEXT`, the Windows resolver's suffix list: a PATH-probe environment
    /// read.  It reads a variable and opens no object, so it raises no card.
    #[cfg(windows)]
    Pathext,
    /// A surface already in normal form, lifted as a `Path`: lexical, with no
    /// I/O behind it.
    SurfaceLift,
    /// Lifts a sigil-expanded spelling for lexical anchoring; opens nothing.
    ResolveSpelling,
    /// A guest path read by the guest's own engine, whose OS spells it as the
    /// guest does: a lexical lift that opens no object.
    GuestNative,
    /// The UTF-8 check a name passes before it is rendered into a sandbox
    /// rule.  A name that is not UTF-8 is refused, never approximated.  A
    /// conversion, not an access.
    #[cfg(unix)]
    RuleText,
    /// Lossy conversion for display only.
    Shown,
    /// Lexically rebases a rendered kernel name onto another.
    #[cfg(target_os = "linux")]
    RenderedRebase,
    /// A non-UTF-8 name is its own collision key.
    #[cfg(any(target_os = "macos", test))]
    CollisionKey,
    /// Lexical name components used for identity, excluding the head and root.
    NormalNames,
    /// The containment kernel's byte-wise prefix test, over two spellings as
    /// given.  Lexical: it opens no object.
    ContainmentPrefix,
    /// Lifts both strings to paths so the containment kernel can compare them;
    /// nothing is resolved.
    #[cfg(target_os = "linux")]
    ContainmentStr,
    /// The containment kernel's component-wise key: a path's components, each
    /// folded as the collision identity folds it.  Lexical.
    CollisionComponents,
    /// POSIX identity is `Path::starts_with` itself, byte-exact per component,
    /// over two strings lifted to paths.  Lexical: no object is opened.
    PosixIdentity,
    /// A name the wire or the walk holds, lifted to a path for a lexical
    /// split: nothing is resolved.
    LexicalLift,
    /// Lexical split of a spelling into its root and names.
    SpellingSplit,
    /// A walked position's final component, if UTF-8.
    RealName,
    /// Lexical parent of a walked position.
    #[cfg(any(target_os = "macos", windows))]
    RealParent,
    /// Lexical ancestors of a walked position.
    RealAncestors,
    /// Whether a position has a parent is whether it is a root: a lexical read
    /// of a position the walk already reached.
    RealRoot,
    /// The spellings above a root already walked, whose ignore files discovery
    /// reads.  The files are read through the walk, so this lists names and
    /// opens nothing.
    IgnoreAncestry,
    /// The names of a root already walked, for ignore discovery.  Lexical.
    IgnoreNormals,
    /// Opens a root as a handle, the root every walk descends from: `/` on
    /// Unix, a drive, share or volume root on Windows.  Path resolution, not
    /// the model's data I/O.
    WalkRoot,
    /// Opens one component relative to a held directory and never follows it,
    /// to reach the object a grant will judge: path resolution, not the
    /// model's data I/O.  The card belongs to the site that then opens the
    /// leaf.
    WalkStep,
    /// Reads a link's target through the handle that opened it, to splice into
    /// the remaining name: path resolution, not data I/O.
    #[cfg(target_os = "linux")]
    WalkLinkRead,
    /// Asks the kernel for a held object's name; the walk verifies its identity.
    #[cfg(target_os = "linux")]
    WalkCurrent,
    /// Stats the handle the walk holds, or one entry of a held directory
    /// without following it: a metadata read, never turn-time data I/O.
    #[cfg(target_os = "linux")]
    WalkStat,
    /// Makes an absent entry of a held directory, which the caller judged as
    /// the absent leaf it is; the directory is then stepped onto.
    WalkMkdir,
    /// Rollback of the atomic `>`: unlinks the staged sibling for a write that
    /// will not land.  The aborted write is the surface; this removal raises
    /// none of its own.
    #[cfg(unix)]
    WalkAbandon,
    /// Removes an entry of a held directory by name, never followed: a file,
    /// a link, or a directory the walk emptied.  The program's own
    /// housekeeping, not a model's data I/O, so it raises no card.
    #[cfg(unix)]
    WalkRemove,
    /// Renames an entry of a held directory within it, over the name it
    /// takes: the program's own rotation and quarantine, so it raises no card.
    #[cfg(unix)]
    WalkRename,
    /// Renames an entry of a held directory within it, to a name none may hold
    /// yet: a publication or the program's own rotation, whose caller cards it.
    #[cfg(unix)]
    RenameVacant,
    /// Reopens a held directory for reading, which an `O_PATH` or `O_SEARCH`
    /// descriptor cannot do: for a listing and a flush, relative to the
    /// directory itself.
    #[cfg(unix)]
    WalkReopenDir,
    /// Derives another handle from a held Windows object without resolving a
    /// name. Data opens belong to their caller's surface; listing, metadata
    /// and sandbox reopens raise no card of their own.
    #[cfg(windows)]
    WalkReopen,
    /// Whether a read or write open would be granted, by name under the held
    /// directory: the `is-readable` and `is-writable` predicates, and a staged
    /// write's check of the file it would replace.  A permission predicate,
    /// not turn-time model data I/O.
    WalkAccess,
    /// The discard device (`/dev/null`, `\\.\NUL`) opened by its fixed name: no
    /// bytes reach or leave the model, and no grant region can contain a
    /// device that is not a file.
    DiscardDevice,
    /// Asks a held handle for the GUID path of its volume, to say whether the
    /// volume is local: the handle's own answer, so no name is resolved.
    #[cfg(windows)]
    WalkVolume,
}

impl Site for Silent {}
