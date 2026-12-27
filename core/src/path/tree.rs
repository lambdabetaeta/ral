//! Directory walks, glob filters, and tree sizes.
//!
//! A walk descends through held directory handles in depth-first name order,
//! polling cancellation at each entry. The root bypasses filtering, and a
//! reached but unreadable entry is always yielded.
//!
//! [`Walk::entries`] judges every directory entered, file read for filter
//! rules, and entry yielded. A caller opening a yielded entry must walk and
//! judge it again.

mod glob;
mod ignore;

pub(crate) use glob::Glob;

use self::ignore::{Layer, Rules};
use crate::authority::policy::{ReadRegion, Ungoverned};
use crate::path::lex::spelled_names;
use crate::path::site::Silent;
use crate::path::{
    Dir, EntryName, Kind, LeafMode, LexicalPath, Listing, Located, NotUtf8, ObjectId, ObjectStat,
    Reading, Stat, Unjudged, failure_trace, git, to_text, utf8, walk, walk_dir,
};
use crate::process::{Cancellation, Scope, SessionScope};
use crate::site::site;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Component, Path};

/// Total bytes of every regular file under `root`, links not followed (a
/// target may leave the tree), judged by no grant: a host-side sizing of its
/// own scratch and log directories, for exarch `/resources`.
#[must_use]
pub fn bytes(root: &Path) -> u64 {
    LexicalPath::absolute(root).map_or(0, |root| {
        Walk::all(&root).bytes(site!(Silent::OwnTreeRegion, Ungoverned::region()))
    })
}

/// What a walk asks of each entry beneath its root, by a state it carries
/// down from each directory to its entries.  The root is yielded whatever
/// its state, which says only whether it is entered.
pub trait Filter {
    type State;

    fn root(&self) -> Self::State;

    /// The state of `name`, an entry of a directory in state `at`, as its
    /// listing stated it; `None` drops it and all beneath it.
    fn step(&self, at: &Self::State, name: &EntryName, stat: Option<&Stat>) -> Option<Self::State>;

    /// Whether the entry is yielded, `is_dir` where it is a directory or a
    /// link the walk followed to one.  An entry the walk could not read is
    /// yielded whatever this says.
    fn yields(&self, _: &Self::State, _is_dir: bool) -> bool {
        true
    }

    fn enters(&self, _: &Self::State) -> bool {
        true
    }
}

/// No filter: every entry, every directory entered.
impl Filter for () {
    type State = ();

    fn root(&self) {}

    fn step(&self, (): &(), _: &EntryName, _: Option<&Stat>) -> Option<()> {
        Some(())
    }
}

/// A predicate on each name: an entry it refuses is dropped with all beneath it.
impl<F: Fn(&EntryName) -> bool> Filter for F {
    type State = ();

    fn root(&self) {}

    fn step(&self, (): &(), name: &EntryName, _: Option<&Stat>) -> Option<()> {
        self(name).then_some(())
    }
}

/// Which entries beneath its root a walk skips, its filter aside.
enum Skip {
    Nothing,
    /// Those an ignore rule matches, and the hidden no rule admits.
    IgnoredAndHidden,
}

/// A tree walk, as far as it is told what to skip.
pub struct Walk<F = ()> {
    root: LexicalPath,
    skip: Skip,
    max_depth: Option<usize>,
    filter: F,
    same_file_system: bool,
    follow_links: bool,
}

impl Walk {
    fn new(root: &LexicalPath, skip: Skip) -> Self {
        Self {
            root: root.clone(),
            skip,
            max_depth: None,
            filter: (),
            same_file_system: false,
            follow_links: false,
        }
    }

    /// Every entry beneath `root` but those the ignore rules match and the
    /// hidden that no rule matches: a `!.visible` whitelist admits a dotfile.
    /// `root` itself always.
    pub fn respecting_ignores(root: &LexicalPath) -> Self {
        Self::new(root, Skip::IgnoredAndHidden)
    }

    /// Every entry beneath `root`.
    pub fn all(root: &LexicalPath) -> Self {
        Self::new(root, Skip::Nothing)
    }

    /// What a search reads beneath `root`, on its file system alone: the
    /// entries the ignore rules keep, or with `hidden` every entry but `.git`.
    pub fn search(root: &LexicalPath, hidden: bool) -> Walk<impl Filter + use<>> {
        let skip = if hidden {
            Skip::Nothing
        } else {
            Skip::IgnoredAndHidden
        };
        Self::new(root, skip)
            .same_file_system()
            .filter(move |name: &EntryName| !hidden || name.as_os_str() != OsStr::new(".git"))
    }
}

impl<F: Filter> Walk<F> {
    /// Enter no directory deeper than `max`.
    #[must_use]
    pub fn max_depth(mut self, max: Option<usize>) -> Self {
        self.max_depth = max;
        self
    }

    /// The walk, asking `filter` of each entry.
    pub fn filter<G: Filter>(self, filter: G) -> Walk<G> {
        let Self {
            root,
            skip,
            max_depth,
            same_file_system,
            follow_links,
            filter: _,
        } = self;
        Walk {
            root,
            skip,
            max_depth,
            filter,
            same_file_system,
            follow_links,
        }
    }

    /// Enter no mount beneath the root: no `/proc`, `/sys`, or `/dev`.
    #[must_use]
    pub fn same_file_system(mut self) -> Self {
        self.same_file_system = true;
        self
    }

    /// Enter a link that names a directory, as the directory.  A link is seen
    /// through to what it names only where the depth and filter would enter it,
    /// or their yield or an ignore rule turns on it.  A directory already on
    /// the way down is not entered again.
    #[must_use]
    pub fn follow_links(mut self) -> Self {
        self.follow_links = true;
        self
    }

    /// The walk's entries, root first, judged by `region`. Each is settled
    /// against `scope` before it is yielded, inside a listing too.
    pub fn entries(self, region: ReadRegion, scope: Scope) -> Entries<F> {
        Entries {
            walk: self,
            region,
            scope,
            started: false,
            root_id: None,
            rules: None,
            stack: Vec::new(),
        }
    }

    /// Total bytes of every regular file the walk yields beneath its root,
    /// run to its end: what the region withholds or the walk cannot read
    /// counts zero.
    pub(crate) fn bytes(self, region: ReadRegion) -> u64 {
        self.entries(region, Scope::clone(&SessionScope::default()))
            .filter_map(Result::ok)
            .filter(|entry| entry.depth() > 0)
            .map(|entry| match entry.found {
                Found::Seen(stat) if stat.kind == Kind::File => stat.len,
                _ => 0,
            })
            .sum()
    }
}

/// An entry as the walk reached it.
#[derive(Debug)]
pub struct WalkEntry {
    /// The entry's spelling as the walk reached it: the root as given, then
    /// each of `names`.  No link in it is resolved: an entry beneath a
    /// followed link is spelled through the link.
    pub shown: LexicalPath,
    /// The names from the root down to the entry, its own last; none for
    /// the root.
    pub names: Vec<EntryName>,
    pub found: Found,
}

/// What the walk found of an entry.
#[derive(Debug)]
pub enum Found {
    /// Stated, and a directory in this state was entered.
    Seen(Stat),
    /// Listed, then unstatable: gone (`NotFound`) or unreadable; neither is
    /// absence.  The root, which no listing lists, is unseen where it cannot
    /// be walked or the region refuses it.
    Unseen(io::Error),
    /// A directory stated but not entered, with why.
    Unentered { stat: Stat, why: Unentered },
}

impl Found {
    /// Why the walk could not read the entry, if it could not: the entry was
    /// unseen, or a directory refused it entry.  A pruning is no failure.
    pub fn unread(&self) -> Option<&io::Error> {
        match self {
            Self::Unseen(e)
            | Self::Unentered {
                why: Unentered::Refused(e),
                ..
            } => Some(e),
            Self::Seen(_)
            | Self::Unentered {
                why: Unentered::Pruned,
                ..
            } => None,
        }
    }
}

/// Why a directory was not entered.  A pruning is not an error.
#[derive(Debug)]
pub enum Unentered {
    /// The region refused it, or the open did.
    Refused(io::Error),
    /// `max_depth`, the filter, `same_file_system`, or a cycle under
    /// `follow_links`.
    Pruned,
}

impl WalkEntry {
    /// How many names lie between the root and the entry.
    pub fn depth(&self) -> usize {
        self.names.len()
    }

    /// Whether the entry was seen, and a file.
    pub fn is_file(&self) -> bool {
        matches!(&self.found, Found::Seen(stat) if stat.kind == Kind::File)
    }

    /// Whether the entry is a directory, or a link the walk followed to one.
    pub fn is_dir(&self) -> bool {
        match &self.found {
            Found::Seen(stat) => stat.kind == Kind::Dir,
            Found::Unentered { .. } => true,
            Found::Unseen(_) => false,
        }
    }

    /// The name a reader takes back unchanged: `spelled`, the root's
    /// cwd-relative spelling, then the names beneath it; with none,
    /// absolute.
    ///
    /// # Errors
    /// A name no ral string can hold.
    pub fn name(&self, spelled: Option<&str>) -> Result<String, NotUtf8> {
        let text = match spelled {
            Some(spelled) => to_text(spelled_names(spelled, &self.names)),
            None => to_text(self.shown.as_path()),
        }?;
        // A program's option parser would read a leading `-`.
        Ok(if text.starts_with('-') {
            format!("./{text}")
        } else {
            text
        })
    }

    /// The names beneath the root, `/`-joined: a key that needs no root to be
    /// compared.  `None` where a name is not UTF-8.
    pub fn key(&self) -> Option<String> {
        let names: Option<Vec<&str>> = (self.names.iter())
            .map(|name| utf8(name.as_os_str().as_ref()).ok())
            .collect();
        Some(names?.join("/"))
    }
}

/// A directory entered, the filter's state there, and what is left of it to
/// yield.
struct Frame<S> {
    dir: Dir<Reading>,
    id: ObjectId,
    shown: LexicalPath,
    names: Vec<EntryName>,
    state: S,
    items: std::vec::IntoIter<Item>,
}

/// An entry the region admitted, as its listing stated it.
type Item = (EntryName, io::Result<ObjectStat>);

/// Which of the files the walk reads a directory lists.
#[derive(Default)]
struct Marks {
    ignore: bool,
    gitignore: bool,
    git: bool,
}

/// The entries of a walk: a depth-first, name-ordered iteration.
pub struct Entries<F: Filter = ()> {
    walk: Walk<F>,
    region: ReadRegion,
    scope: Scope,
    started: bool,
    root_id: Option<ObjectId>,
    rules: Option<Rules>,
    stack: Vec<Frame<F::State>>,
}

impl<F: Filter> Iterator for Entries<F> {
    type Item = Result<WalkEntry, Cancellation>;

    fn next(&mut self) -> Option<Self::Item> {
        let next = if self.started {
            self.advance().transpose()
        } else {
            self.started = true;
            Some(self.root())
        };
        if matches!(next, Some(Err(_))) {
            self.stack.clear();
        }
        next
    }
}

impl<F: Filter> Entries<F> {
    /// The next entry beneath the root.
    fn advance(&mut self) -> Result<Option<WalkEntry>, Cancellation> {
        while let Some(frame) = self.stack.last_mut() {
            let Some(item) = frame.items.next() else {
                self.stack.pop();
                if let Some(rules) = &mut self.rules {
                    rules.leave();
                }
                continue;
            };
            self.scope.poll()?;
            if let Some(entry) = self.step(item)? {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    /// The root: yielded whatever the filter says, entered through a link.
    /// One whose target makes no difference is stated unfollowed.
    fn root(&mut self) -> Result<WalkEntry, Cancellation> {
        self.scope.poll()?;
        let root = self.walk.root.clone();
        let state = self.walk.filter.root();
        let found = if self.looks_through(&state, 0) {
            match walk_dir(&root) {
                Ok(dir) => self.enter_root(dir, state)?,
                Err(why) => self.shallow_root(&root, why),
            }
        } else {
            stated(self.unfollowed(&root), pruned)
        };
        Ok(WalkEntry {
            shown: root,
            names: Vec::new(),
            found,
        })
    }

    fn enter_root(&mut self, dir: Dir, state: F::State) -> Result<Found, Cancellation> {
        let Ok(dir) = self.region.judge(dir) else {
            return Ok(Found::Unseen(denied()));
        };
        let stat = dir.stat().clone();
        if !self.enters(&state, 0) {
            return Ok(pruned(stat));
        }
        self.root_id = Some(dir.trace().last_id());
        if !matches!(self.walk.skip, Skip::Nothing) {
            self.rules = Some(self.ancestry(&dir));
        }
        let shown = self.walk.root.clone();
        Ok(match self.enter(dir, shown, Vec::new(), state)? {
            Ok(()) => Found::Seen(stat),
            Err(e) => refused(stat, e),
        })
    }

    /// Whether a directory `depth` names below the root, in `state`, is entered.
    fn enters(&self, state: &F::State, depth: usize) -> bool {
        self.walk.max_depth.is_none_or(|max| depth < max) && self.walk.filter.enters(state)
    }

    /// Whether what a link in `state` names makes a difference: it would be
    /// entered, is yielded only as, or only not as, a directory, or may be
    /// skipped as one.
    fn looks_through(&self, state: &F::State, depth: usize) -> bool {
        let filter = &self.walk.filter;
        self.enters(state, depth)
            || filter.yields(state, true) != filter.yields(state, false)
            || !matches!(self.walk.skip, Skip::Nothing)
    }

    /// A root that could not be entered: a file, a link to nothing or round in
    /// a loop, or a directory the walk could not enter, with `why`.
    fn shallow_root(&self, root: &LexicalPath, why: io::Error) -> Found {
        let followed = self.region.locate(root);
        // A followed walk that reaches nothing — an absent leaf, no directory on
        // the way, or a loop — is retried without following: the link is the entry.
        let reached = match &followed {
            Ok(located) => located.trace().kind().is_some(),
            Err(e) => !names_no_directory(e) && !crate::path::is_loop(e),
        };
        let located = if reached {
            followed
        } else {
            self.unfollowed(root).or(followed)
        };
        stated(located, |stat| refused(stat, why))
    }

    fn unfollowed(&self, root: &LexicalPath) -> io::Result<Located<Reading>> {
        let located = walk(root, LeafMode::NoFollow)?;
        self.region.judge(located).map_err(|_| denied())
    }

    /// One entry of the directory on top, unless the filter drops it, does
    /// not yield it, or an ignore rule skips it.  One the walk could not read
    /// is yielded whatever the filter would yield, so that no reader is
    /// unaware of what it could not read.
    fn step(&mut self, (name, object): Item) -> Result<Option<WalkEntry>, Cancellation> {
        let top = self.stack.last().expect("an entry belongs to a directory");
        let stat = object.as_ref().ok().map(|object| &object.stat);
        let Some(state) = self.walk.filter.step(&top.state, &name, stat) else {
            return Ok(None);
        };
        let linked = (self.walk.follow_links
            && stat.is_some_and(|s| s.kind == Kind::Symlink)
            && self.looks_through(&state, top.names.len() + 1))
        .then(|| self.follow(&name));
        let is_dir = stat.is_some_and(|s| s.kind == Kind::Dir) || matches!(linked, Some(Ok(_)));
        if self.skips(&name, is_dir, hidden(&name, stat)) {
            return Ok(None);
        }
        let shown = top.shown.join(&name);
        let names = [&top.names[..], std::slice::from_ref(&name)].concat();
        let object = match object {
            Ok(object) => object,
            Err(e) => {
                return Ok(Some(WalkEntry {
                    shown,
                    names,
                    found: Found::Unseen(e),
                }));
            }
        };
        let yields = self.walk.filter.yields(&state, is_dir);
        let found = match (is_dir, linked) {
            // A loop, like a dangling link, has nothing behind it to hide.
            (false, Some(Err(e))) if !names_no_directory(&e) && !crate::path::is_loop(&e) => {
                refused(object.stat, e)
            }
            (false, _) => Found::Seen(object.stat),
            (true, _) if !self.enters(&state, names.len()) => pruned(object.stat),
            (true, linked) => self.descend(&name, object, linked, (&shown, &names), state)?,
        };
        Ok((yields || found.unread().is_some()).then_some(WalkEntry {
            shown,
            names,
            found,
        }))
    }

    /// The directory that the link `name` leads to, from the held directory
    /// and its ancestors.  Whatever the region withholds there is as absent.
    fn follow(&self, name: &EntryName) -> io::Result<Dir<Reading>> {
        let top = self.stack.last().expect("a link belongs to a directory");
        let absent = || io::Error::from(io::ErrorKind::NotFound);
        match top.dir.open_dir_via_link(name) {
            Ok(dir) => self.region.judge(dir).map_err(|_| absent()),
            Err(e) => match failure_trace(&top.shown.join(name), &e) {
                Ok(at) if !self.region.reaches(&at) => Err(absent()),
                _ => Err(e),
            },
        }
    }

    /// A directory the depth and the filter would enter, in `state`:
    /// entered, or why not.
    fn descend(
        &mut self,
        name: &EntryName,
        ObjectStat { mut stat, id }: ObjectStat,
        linked: Option<io::Result<Dir<Reading>>>,
        (shown, names): (&LexicalPath, &[EntryName]),
        state: F::State,
    ) -> Result<Found, Cancellation> {
        let beyond = |id: ObjectId| {
            let elsewhere = self.walk.same_file_system
                && self.root_id.is_some_and(|root| !root.same_volume(id));
            let cycle = self.walk.follow_links && self.stack.iter().any(|frame| frame.id == id);
            elsewhere || cycle
        };
        let opened = match linked {
            Some(opened) => opened,
            None if beyond(id) => return Ok(pruned(stat)),
            None => self.stack.last().map_or_else(
                || Err(io::ErrorKind::NotFound.into()),
                |top| {
                    let dir = top.dir.open_dir(name)?;
                    self.region.judge(dir).map_err(|_| denied())
                },
            ),
        };
        let dir = match opened {
            Ok(dir) if beyond(dir.trace().last_id()) => return Ok(pruned(stat)),
            Ok(dir) => dir,
            Err(e) => return Ok(refused(stat, e)),
        };
        if stat.kind == Kind::Symlink {
            stat = dir.stat().clone();
        }
        Ok(
            match self.enter(dir, shown.clone(), names.to_vec(), state)? {
                Ok(()) => Found::Seen(stat),
                Err(e) => refused(stat, e),
            },
        )
    }

    /// Whether the walk's [`Skip`] drops the entry.
    fn skips(&self, name: &EntryName, is_dir: bool, hidden: bool) -> bool {
        let ignored = |hidden| {
            (self.rules.as_ref()).is_some_and(|rules| rules.skips(name.as_os_str(), is_dir, hidden))
        };
        match self.walk.skip {
            Skip::Nothing => false,
            Skip::IgnoredAndHidden => ignored(hidden),
        }
    }

    /// List `dir`, take its ignore files, and make it the directory on top.
    /// The listing is judged entry by entry and stated as it goes, the scope
    /// polled between entries: what the region admits is what is left to
    /// yield.
    ///
    /// # Errors
    /// The scope's stop; the listing's own failure, inside.
    fn enter(
        &mut self,
        dir: Dir<Reading>,
        shown: LexicalPath,
        names: Vec<EntryName>,
        state: F::State,
    ) -> Result<io::Result<()>, Cancellation> {
        let (items, marks) = match self.list(&dir)? {
            Ok(listed) => listed,
            Err(e) => return Ok(Err(e)),
        };
        let name = names.last().map(EntryName::as_os_str);
        let layer =
            (self.rules.as_ref()).map(|rules| self.layer(rules, &dir, &marks, name.is_some()));
        if let (Some(rules), Some(layer)) = (&mut self.rules, layer) {
            match name {
                Some(name) => rules.enter(name, layer),
                None => rules.push(layer),
            }
        }
        self.stack.push(Frame {
            id: dir.trace().last_id(),
            dir,
            shown,
            names,
            state,
            items: items.into_iter(),
        });
        Ok(Ok(()))
    }

    fn list(&self, dir: &Dir<Reading>) -> Result<io::Result<(Vec<Item>, Marks)>, Cancellation> {
        match dir.read_dir() {
            Ok(listing) => self.admit(listing).map(Ok),
            Err(e) => Ok(Err(e)),
        }
    }

    fn admit(&self, listing: Listing<'_>) -> Result<(Vec<Item>, Marks), Cancellation> {
        let (mut items, mut marks) = (Vec::new(), Marks::default());
        for entry in listing {
            self.scope.poll()?;
            match entry.name().as_os_str().as_encoded_bytes() {
                b".ignore" => marks.ignore = true,
                b".gitignore" => marks.gitignore = true,
                b".git" => marks.git = true,
                _ => {}
            }
            if self.region.admits(&entry) {
                items.push(entry.into_parts());
            }
        }
        Ok((items, marks))
    }

    /// The rules the entered directory `dir` adds to those above it.
    fn layer(&self, rules: &Rules, dir: &Dir<Reading>, marks: &Marks, named: bool) -> Layer {
        let dot_git = marks.git.then(|| self.dot_git_in(dir)).flatten();
        let within = dot_git.is_some() || rules.in_repository();
        let depth = rules.depth() + usize::from(named);
        let read = |name: &str| {
            let name = EntryName::parse(OsStr::new(name)).ok()?;
            let found = self.region.judge(dir.locate(&name, LeafMode::Follow).ok()?);
            slurp(&found.ok()?).ok().map(ignore::text)
        };
        self.assemble(depth, marks, dot_git.as_ref(), within, read)
    }

    /// The rules the directory `real`, above the root, adds, `dot_git` its
    /// `.git`: read by name, since no handle on it is held.
    fn above(&self, real: &Path, dot_git: Option<&(LexicalPath, bool)>, within: bool) -> Layer {
        let marks = Marks {
            ignore: true,
            gitignore: true,
            git: true,
        };
        let read = |name: &str| {
            let at = LexicalPath::absolute(&real.join(name))?;
            read_named(&self.region, &at).ok().map(ignore::text)
        };
        self.assemble(normals(real).len(), &marks, dot_git, within, read)
    }

    fn assemble(
        &self,
        depth: usize,
        marks: &Marks,
        dot_git: Option<&(LexicalPath, bool)>,
        within: bool,
        read: impl Fn(&str) -> Option<String>,
    ) -> Layer {
        let ignore = marks.ignore.then(|| read(".ignore")).flatten();
        let gitignore = (marks.gitignore && within)
            .then(|| read(".gitignore"))
            .flatten();
        let exclude = dot_git.and_then(|(at, is_dir)| {
            let file = git::info_exclude(at.as_path(), *is_dir, |p| read_text(&self.region, p))?;
            read_named(&self.region, &file).ok().map(ignore::text)
        });
        Layer::new(
            depth,
            dot_git.is_some(),
            ignore.as_deref(),
            gitignore.as_deref(),
            exclude.as_deref(),
        )
    }

    /// The rules of every directory above the root, and the names that lead
    /// to it: `.ignore` of each up to the filesystem root, and `.gitignore`
    /// of those within the nearest repository.
    fn ancestry(&self, root: &Dir<Reading>) -> Rules {
        let real = root.real();
        let mut rules = Rules::new(normals(real.as_path()));
        let above: Vec<(&Path, Option<(LexicalPath, bool)>)> =
            site!(Silent::IgnoreAncestry, real.as_path() => ancestors())
                .skip(1)
                .map(|at| (at, self.dot_git_at(at)))
                .collect();
        let nearest = above.iter().position(|(_, dot_git)| dot_git.is_some());
        for (i, (at, dot_git)) in above.iter().enumerate().rev() {
            rules.push(self.above(at, dot_git.as_ref(), nearest.is_some_and(|n| i <= n)));
        }
        rules
    }

    /// The `.git` of the entered directory `dir`, where one is there and the
    /// region reads it: its spelling, and whether it is a directory.
    fn dot_git_in(&self, dir: &Dir<Reading>) -> Option<(LexicalPath, bool)> {
        let name = EntryName::parse(OsStr::new(".git")).ok()?;
        let found = dir.locate(&name, LeafMode::Follow).ok()?;
        self.dot_git(
            LexicalPath::absolute(&dir.real().as_path().join(".git"))?,
            found,
        )
    }

    /// [`dot_git_in`](Self::dot_git_in) of a directory held by name.
    fn dot_git_at(&self, real: &Path) -> Option<(LexicalPath, bool)> {
        let at = LexicalPath::absolute(&real.join(".git"))?;
        let found = walk(&at, LeafMode::Follow).ok()?;
        self.dot_git(at, found)
    }

    /// `found`, the `.git` at `at`, as the region reads it.
    fn dot_git(&self, at: LexicalPath, found: Located<Unjudged>) -> Option<(LexicalPath, bool)> {
        let is_dir = self.region.judge(found).ok()?.trace().kind()? == Kind::Dir;
        Some((at, is_dir))
    }
}

/// The file at `path`: a file `region` refuses is not read.
fn read_named(region: &ReadRegion, path: &LexicalPath) -> io::Result<Vec<u8>> {
    slurp(&region.locate(path)?)
}

/// [`read_named`] as the text git discovery reads.
pub(crate) fn read_text(region: &ReadRegion, path: &LexicalPath) -> io::Result<String> {
    String::from_utf8(read_named(region, path)?).map_err(io::Error::other)
}

/// A regular file whole: a pipe or a device, read unasked, need never end, nor
/// a file with holes fit in memory.
fn slurp(file: &Located<Reading>) -> io::Result<Vec<u8>> {
    if (file.stat()).is_some_and(|stat| stat.kind != Kind::File || stat.len >= 64 << 20) {
        return Err(io::Error::other("it is not a regular file under 64 MiB"));
    }
    let mut bytes = Vec::new();
    file.read()?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The names of `path` beneath its root.
fn normals(path: &Path) -> Vec<OsString> {
    site!(Silent::IgnoreNormals, path => components())
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_owned()),
            _ => None,
        })
        .collect()
}

/// Hidden: a leading dot, and on Windows the hidden attribute.
fn hidden(name: &EntryName, stat: Option<&Stat>) -> bool {
    #[cfg(windows)]
    if stat.is_some_and(|stat| stat.hidden) {
        return true;
    }
    #[cfg(not(windows))]
    let _ = stat;
    name.as_os_str().as_encoded_bytes().starts_with(b".")
}

/// Whether a failure to reach a directory says that none is there: nothing, or
/// a non-directory.  Any other is the walk's and is reported.
pub(crate) fn names_no_directory(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

/// The root `located`, not entered; `dir` says what a directory is.
fn stated(located: io::Result<Located<Reading>>, dir: impl FnOnce(Stat) -> Found) -> Found {
    match located.map(|located| located.stat().cloned()) {
        Ok(None) => Found::Unseen(io::ErrorKind::NotFound.into()),
        Ok(Some(stat)) if stat.kind == Kind::Dir => dir(stat),
        Ok(Some(stat)) => Found::Seen(stat),
        Err(e) => Found::Unseen(e),
    }
}

fn refused(stat: Stat, e: io::Error) -> Found {
    Found::Unentered {
        stat,
        why: Unentered::Refused(e),
    }
}

fn pruned(stat: Stat) -> Found {
    Found::Unentered {
        stat,
        why: Unentered::Pruned,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod differential;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
