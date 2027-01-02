//! A project's config file asks; the copy that was approved holds. That copy lies in the
//! project's folder of exarch's state, where no agent writes.

use super::{Config, Run, Settings, Stated};
use crate::app::{App, CONFIG_FILE};
use crate::card::{Diff, Tag};
use crate::exarchate::IdleLimit;
use crate::policy::without_session;
use crate::provider::ServiceName;
use crate::provider::identity::key_var;
use crate::provider::keychain::Keychain;
use crate::record::ConfigFile;
use ral_core::authority::grant::freeze::{PathBase, WrittenPath};
use ral_core::authority::grant::value::{AnyWord, Grant, Item, Server, Side, Target};
use ral_core::data::datum::Datum;
use ral_core::data::json::{from_datum_slice, to_datum_vec};
use ral_core::own::{OwnDir, UserFile, read_laid};
use ral_core::path::{CwdPath, Visibility, XdgKind, shown, whereabouts};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::syntax::{in_sentence, printable};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

const ANSWER: &str = "config.json";
/// More of a project's file than this is not read.
const MOST: u64 = 1 << 16;
const LABEL: &str = "project config";

/// What was last answered about a project's file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum)]
pub(crate) struct Answer {
    file: PathBuf,
    approved: Config,
    /// The text that was shown when that was approved.
    text: String,
    refused: Option<Config>,
    /// As [`crate::policy::CapabilityFile::before`].
    before: Vec<PathBuf>,
}

/// `before`, and where `then` let an agent write in the project of `folder` and beyond.
fn once_written(before: &[PathBuf], then: &Config, folder: &CwdPath) -> Vec<PathBuf> {
    let there = without_session(folder);
    let mut once = before.to_vec();
    // `any` tells of no place that is worse than another, and what cannot be found was not written.
    for item in then.grant.allow.write.iter().flatten() {
        if let Item::One(place) = item
            && let Ok(Some(at)) = there.resolve_path(place)
            && !once.iter().any(|had| had.as_os_str() == at.as_str())
        {
            once.push(at.as_str().into());
        }
    }
    once
}

fn file_in(folder: &Path) -> PathBuf {
    folder.join(".exarch").join(CONFIG_FILE)
}

fn answer(project: Option<&OwnDir>) -> Result<Answer, String> {
    match project.map(|project| project.read(ANSWER)) {
        Some(Ok(bytes)) => from_datum_slice(&bytes).map_err(|why| {
            let at = project.map(|project| shown(project.path().join(ANSWER)));
            format!(
                "what you approved of the project's config is unreadable: {why}. Delete {}, and \
                 start again in a terminal to be asked anew",
                at.unwrap_or_default()
            )
        }),
        Some(Err(why)) if why.kind() != io::ErrorKind::NotFound => Err(why.to_string()),
        _ => Ok(Answer::default()),
    }
}

/// The approved copy of the file of `project`, `None` where it says nothing.
///
/// # Errors
/// It cannot be read.
pub(crate) fn approved(project: Option<&OwnDir>) -> Result<Option<Stated>, String> {
    let answer = answer(project)?;
    let stated =
        (answer.approved != Config::default() || !answer.before.is_empty()).then_some(Stated {
            path: answer.file,
            says: answer.approved,
            before: answer.before,
        });
    Ok(stated)
}

/// The text of the project's file, empty where there is none.
fn written(file: &Path) -> Result<String, String> {
    Ok(read_laid(file, MOST)?.unwrap_or_default())
}

/// The line for a start where the file in `folder` has not the text that was approved. The file is
/// not run.
pub(crate) fn differs(app: App, folder: &Path) -> Option<String> {
    let file = file_in(folder);
    let was = answer(app.existing_project(folder).ok()?.as_ref());
    let same = matches!((&was, written(&file)), (Ok(was), Ok(text)) if was.text == text);
    (!same).then(|| {
        format!(
            "{} has another text than what you approved, and what you approved holds: a start in \
             a terminal asks about what is new in it, and `exarch --ask` also about what you \
             refused",
            printable(&shown(file))
        )
    })
}

fn read(run: Run, label: &str, file: &Path, text: &str, cwd: &CwdPath) -> Result<Config, String> {
    let origin = SourceFile::new(file).map_err(|why| format!("{label} {why}"))?;
    super::read(run, text, &SourceOrigin::File(origin), label, cwd)
}

/// As [`read`]: nothing where `text` is empty.
fn says(run: Run, label: &str, file: &Path, text: &str, cwd: &CwdPath) -> Result<Config, String> {
    if text.is_empty() {
        return Ok(Config::default());
    }
    read(run, label, file, text, cwd)
}

/// Ask about the file of the project in `folder` where its value is new, or `again` where it was
/// refused, and keep the answer. What does not `fits` the other files is not asked about.
///
/// # Errors
/// No answer was given, or it could not be kept.
pub(crate) fn ask(
    app: App,
    folder: &CwdPath,
    again: bool,
    fits: impl FnOnce(Stated) -> Result<(), String>,
    lines: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<(), String> {
    let file = file_in(folder.as_path());
    let was = || answer(app.existing_project(folder.as_path())?.as_ref());
    let before = was()?;
    let read = written(&file).and_then(|text| {
        let now = says(Run::Starting, LABEL, &file, &text, folder)?;
        if !text.is_empty() {
            fits(Stated {
                path: file.clone(),
                says: now.clone(),
                before: Vec::new(),
            })?;
        }
        Ok((now, text))
    });
    let shown = printable(&shown(&file));
    let failed = |why: io::Error| format!("about {shown}: {why}");
    let (now, text) = match read {
        Ok((_, text)) if text.is_empty() && before == Answer::default() => return Ok(()),
        Ok(read) => read,
        Err(why) => {
            // Of what an agent may have written, nothing acts on the terminal.
            let why: String = why.lines().map(|line| printable(line) + "\n").collect();
            return writeln!(out, "{shown}: {why}What you approved of it before holds.")
                .map_err(failed);
        }
    };
    let next = Answer {
        file,
        before: once_written(&before.before, &before.approved, folder),
        approved: now,
        text,
        refused: None,
    };
    let next = asked(&before, next, again, folder, lines, out).map_err(failed)?;
    if next == before {
        return Ok(());
    }
    let _lock = Keychain::for_app(app).lock()?;
    if was()? != before {
        return Err(format!(
            "another exarch was answered about {shown} meanwhile, so nothing is changed here: start \
             again"
        ));
    }
    let project = app.project(folder.as_path())?;
    Ok(project.replace(ANSWER, &to_datum_vec(next), Visibility::Private)?)
}

/// What to keep: `next`, once the person has said yes, or where it says the same as `was`. What
/// he refused he is asked about `again`, or not.
fn asked(
    was: &Answer,
    next: Answer,
    again: bool,
    folder: &CwdPath,
    lines: &mut impl BufRead,
    out: &mut impl Write,
) -> io::Result<Answer> {
    if next.approved == was.approved {
        let (refused, before) = (was.refused.clone(), was.before.clone());
        return Ok(Answer {
            refused,
            before,
            ..next
        });
    }
    if !again && was.refused.as_ref() == Some(&next.approved) {
        return Ok(was.clone());
    }
    let heading = if was.text.is_empty() {
        "is new to exarch:"
    } else if was.text == next.text {
        "has the text that it had, and says something else now, since it reads what may change, \
         such as an environment variable."
    } else {
        "says something else than what you approved:"
    };
    let file = ral_core::path::shown_at_home(&next.file);
    writeln!(out, "{} {heading}", printable(&file))?;
    let diff = Diff::between(&was.text, &next.text);
    for row in diff.hunks.iter().flat_map(|hunk| &hunk.rows) {
        let sign = match row.tag {
            Tag::Context => ' ',
            Tag::Del => '-',
            Tag::Add => '+',
        };
        let line = row.text().replace('\t', "    ");
        writeln!(out, "  {sign} {}", printable(&line))?;
    }
    if diff.cut() > 0 {
        writeln!(out, "  and {} more changed lines", diff.cut())?;
    }
    let mut told = told(ConfigFile::Project, &was.approved, &next.approved, folder);
    if told.is_empty() {
        told.push("nothing: it is the same in other words.".into());
    }
    writeln!(out, "\nWhat this does:\n  {}\n", told.join("\n  "))?;
    loop {
        write!(out, "  [y] yes    [n] no, go on as before: ")?;
        out.flush()?;
        let mut said = String::new();
        if lines.read_line(&mut said)? == 0 {
            let why = "no answer came, so nothing is changed: start again to be asked";
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, why));
        }
        match said.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(next),
            "n" | "no" => {
                let refused = Some(next.approved);
                return Ok(Answer {
                    refused,
                    ..was.clone()
                });
            }
            _ => {}
        }
    }
}

/// What a yes to a text for one of the files writes and does.
pub(crate) struct Weighed {
    /// The text that the person approved: of the global file, the one that it has.
    pub(crate) was: String,
    /// The file as it would hold.
    pub(crate) now: Stated,
    /// In plain words.
    pub(crate) does: Vec<String>,
}

/// Where the file `of` is, for the project in `folder`.
pub(crate) fn place(app: App, of: ConfigFile, folder: &CwdPath) -> Result<PathBuf, String> {
    Ok(match of {
        ConfigFile::Project => file_in(folder.as_path()),
        ConfigFile::Global => global_file(app)?.path().to_owned(),
    })
}

/// Weigh `text` for the file `of`, of which the exarchate has `held`, under `base`.
///
/// # Errors
/// Either cannot be read, or both say the same; a person would not see all of `text`, or not see
/// what else is lost with the file.
pub(crate) fn weigh(
    app: App,
    of: ConfigFile,
    folder: &CwdPath,
    text: &str,
    held: Option<&Stated>,
    base: &str,
) -> Result<Weighed, String> {
    let plain = text.replace('\t', "    ");
    if plain.lines().any(|line| printable(line) != line) {
        return Err("it holds what does not show on a screen".into());
    }
    if text.len() as u64 > MOST {
        return Err(format!("it is longer than {MOST} bytes"));
    }
    let path = place(app, of, folder)?;
    let (was, had, says, before) = match of {
        ConfigFile::Project => {
            let was = answer(app.existing_project(folder.as_path())?.as_ref())?;
            let there = written(&path)?;
            if there != was.text && there != text {
                return Err(format!(
                    "{} has another text, which nobody approved and which would be lost: propose \
                     that text, or let the person look at it first",
                    shown(&path)
                ));
            }
            let says = says(Run::Living, LABEL, &path, text, folder)?;
            (was.text, was.approved, says, was.before)
        }
        ConfigFile::Global => {
            let was = global_file(app)?.read()?.unwrap_or_default();
            let had = says(Run::Living, super::LABEL, &path, &was, folder)?;
            // Nobody is asked about it again, so it must say the same everywhere.
            if text.contains('~') || text.contains("xdg:") {
                return Err(
                    "a text for the global file holds no `~` and no `xdg:`: write `home or \
                            `xdg-config"
                        .into(),
                );
            }
            let says = read(Run::Bare, super::LABEL, &path, text, folder)
                .map_err(|why| format!("{why}\nA text for the global file runs no command."))?;
            let before = held.map_or_default(|held| held.before.clone());
            (was, had, says, before)
        }
    };
    if Diff::between(&was, text).cut() > 0 {
        return Err("it changes more lines than are shown".into());
    }
    let nothing = Config::default();
    let held = held.map_or(&nothing, |held| &held.says);
    if says == had {
        let here = if held == &had {
            ""
        } else {
            ", and this exarchate has it from its next start"
        };
        return Err(format!("it says that already{here}"));
    }
    let does = effect(of, (&had, &says, held), folder, base);
    let before = once_written(&before, &had, folder);
    let now = Stated { path, says, before };
    Ok(Weighed { was, now, does })
}

pub(crate) fn global_file(app: App) -> Result<UserFile, String> {
    Ok(UserFile::xdg(app.name(), XdgKind::Config, app.config_file)?)
}

/// Write `text` as the file `of`, and that the person approved what it says `now`. No link is
/// followed in a project, where an agent may have laid it to have exarch write elsewhere.
///
/// # Errors
/// What could not be written.
pub(crate) fn write(
    app: App,
    of: ConfigFile,
    folder: &CwdPath,
    text: &str,
    now: &Stated,
) -> Result<(), String> {
    if of == ConfigFile::Global {
        return Ok(global_file(app)?.replace(text)?);
    }
    let at = whereabouts(folder.as_path()).map_err(|why| why.to_string())?;
    let laid = OwnDir::at_real(at.real())?.make_dir(".exarch")?;
    laid.replace(CONFIG_FILE, text.as_bytes(), Visibility::Public)?;
    let answer = Answer {
        file: now.path.clone(),
        approved: now.says.clone(),
        text: text.to_owned(),
        refused: None,
        before: now.before.clone(),
    };
    let kept = app
        .project(folder.as_path())
        .and_then(|project| project.replace(ANSWER, &to_datum_vec(answer), Visibility::Private));
    kept.map_err(|why| format!("the file has the new text, but your yes could not be kept: {why}"))
}

/// What changes where the file `of` says `now` in place of what it `had`, and what of that for this
/// exarchate, which has `held` of it, under `base`.
fn effect(
    of: ConfigFile,
    (had, now, held): (&Config, &Config, &Config),
    folder: &CwdPath,
    base: &str,
) -> Vec<String> {
    let mut does = told(of, had, now, folder);
    if held != had {
        let here = told(of, held, now, folder);
        let here = if here.is_empty() {
            "nothing changes.".into()
        } else {
            here.join(" ")
        };
        does.push(format!(
            "This exarchate has an older copy, so for it: {here}"
        ));
    }
    does.push(match base {
        "dangerous" => {
            "This exarchate is under `--base dangerous`, where no config file's `allow` \
                        or `deny` holds: they count from another start."
                .into()
        }
        "reasonable" => {
            "It holds from each agent's next command; what runs now goes on as it began. `/clear` \
              ends what an agent and its helpers left running, but no program that is detached."
                .into()
        }
        _ => format!(
            "Under `--base {base}`, what it allows counts here only where that base allows it \
             too, but for variables; the rest holds from each agent's next command. What runs now \
             goes on as it began."
        ),
    });
    let idle = |of: &Config| (of.settings.agent_idle, of.settings.exarchate_idle);
    if idle(had) != idle(now) {
        does.push("The idle times count from the next start.".into());
    }
    if had.settings.providers != now.settings.providers {
        does.push("A provider's key in the environment counts from the next start.".into());
    }
    does
}

/// The file that is told of, and the project's folder.
type At<'a> = (ConfigFile, &'a CwdPath);

/// The place that `written` names: itself where `..` may lead out of what the words would say.
fn path(written: &WrittenPath, (of, folder): At<'_>) -> String {
    let payload = in_sentence(&written.payload);
    let tagged = || format!("`{} {payload}", written.base.tag());
    let up = written.payload.split(['/', '\\']).any(|part| part == "..");
    let start = match of {
        ConfigFile::Project => "this project's folder",
        ConfigFile::Global => "the folder of whatever project you start in",
    };
    match (written.base, &*written.payload) {
        (PathBase::Cwd, "" | ".") => start.into(),
        (PathBase::Cwd, _) if of == ConfigFile::Global && up => format!("{payload} from {start}"),
        (PathBase::Gitdir, _) if of == ConfigFile::Global => tagged(),
        _ if up => (without_session(folder).resolve_path(written).ok().flatten())
            .map_or_else(tagged, |at| in_sentence(&shown(at.as_str()))),
        (PathBase::Cwd, _) => format!("{payload} in {start}"),
        (PathBase::Home, "" | ".") => "~".into(),
        (PathBase::Home, _) => format!("~/{payload}"),
        (PathBase::Absolute, _) => payload,
        _ => tagged(),
    }
}

/// What an agent does, to what, and what that brings with it, up to the end of the sentence.
type Act = (&'static str, String, &'static str);

/// Running reads too.
fn run(target: &Target, at: At<'_>) -> Act {
    let (what, brings) = match target {
        Target::Name(name) => (in_sentence(name), ", and read that program."),
        Target::Bundled => ("the tools that ral brings".into(), "."),
        Target::File(file) => (path(file, at), ", and read it."),
        Target::Dir(dir) => (
            format!("every program in {}", path(dir, at)),
            ", and read everything there.",
        ),
        Target::Select(selector) => (
            format!("every program of {}", selector.name()),
            ", and read everything in its folders.",
        ),
    };
    ("run", what, brings)
}

/// How [`acts`] speaks of reading, of writing and of a variable.
type Words = [&'static str; 3];

/// Where an agent gets more.
const GIVEN: Words = [
    "read what is in",
    "read, change and delete what is in",
    "read one more environment variable,",
];
const LOST: Words = [
    "read what is in",
    "change or delete what is in",
    "read the environment variable",
];
/// What may not be read may not be written nor run either.
const DENIED: Words = [
    "read, change, delete or run what is in",
    "change or delete what is in",
    "read the environment variable",
];

/// What the entries of a side are about, each in words of its own.
fn acts(side: &Side, [reads, writes, knows]: Words, whose: At<'_>) -> BTreeSet<Act> {
    fn each<T>(
        list: Option<&[Item<T>]>,
        any: (&'static str, &str, &'static str),
        one: impl Fn(&T) -> Act,
    ) -> impl Iterator<Item = Act> {
        list.unwrap_or_default().iter().map(move |item| match item {
            Item::Any => (any.0, any.1.into(), any.2),
            Item::One(entry) => one(entry),
        })
    }
    let Side {
        read,
        write,
        run: runs,
        net,
        env,
        gpu,
        editor,
        shell,
    } = side;
    let left = ", and programs that you run from there later may be the agents' work.";
    let online = (
        "use the network",
        "in the programs that it runs, by its provider's search or at an MCP server",
        ".",
    );
    let sent = ", with the token that you save by `exarch login`. It sees what they send it.";
    let secret = ". It may be a secret.";
    let verb = |kind, verb: &str| ("use", format!("ral's {kind} verb `{verb}"), ".");
    each(read.as_deref(), (reads, "any folder", "."), |at| {
        (reads, path(at, whose), ".")
    })
    .chain(each(write.as_deref(), (writes, "any folder", left), |at| {
        (writes, path(at, whose), left)
    }))
    .chain(each(runs.as_deref(), ("run", "any program", "."), |of| {
        run(of, whose)
    }))
    .chain(each(net.as_deref(), online, |Server::Mcp(address)| {
        ("call", printable(address), sent)
    }))
    .chain(each(
        env.as_deref(),
        ("read", "every environment variable", secret),
        |name| (knows, in_sentence(&name.0), secret),
    ))
    .chain((gpu.iter().flatten()).map(|AnyWord::Any| ("use", "the GPU".into(), ".")))
    .chain(each(
        editor.as_deref(),
        ("use", "ral's editor verbs", "."),
        |of| verb("editor", of.into()),
    ))
    .chain(each(
        shell.as_deref(),
        ("use", "ral's shell verbs", "."),
        |of| verb("shell", of.into()),
    ))
    .collect()
}

/// One sentence for each thing that the file `of` says `now`, of the project in `folder` or of all,
/// and `was` does not, or the other way round: none exactly where both say the same.
fn told(of: ConfigFile, was: &Config, now: &Config, folder: &CwdPath) -> Vec<String> {
    let whose = match of {
        ConfigFile::Project => "agent in this project",
        ConfigFile::Global => "agent on this computer",
    };
    let Config { grant, settings } = now;
    let Grant { allow, deny } = grant;
    let (had, before) = (&was.grant, &was.settings);
    let mut said = Vec::new();
    let mut tell = |side: &Side, less: &Side, words, sentence: &dyn Fn(&Act) -> String| {
        let new = &acts(side, words, (of, folder)) - &acts(less, words, (of, folder));
        said.extend(new.iter().map(sentence));
    };
    tell(allow, &had.allow, GIVEN, &|(act, what, brings)| {
        format!("allows every {whose} to {act} {what}{brings}")
    });
    tell(&had.allow, allow, LOST, &|(act, what, _)| {
        format!("no longer allows any {whose} to {act} {what}, though something else may.")
    });
    tell(deny, &had.deny, DENIED, &|(act, what, _)| {
        format!("forbids every {whose} to {act} {what}, whatever allows it.")
    });
    tell(&had.deny, deny, DENIED, &|(act, what, _)| {
        format!("no longer forbids any {whose} to {act} {what}, though something else may.")
    });
    let Settings {
        providers,
        places,
        agent_idle,
        exarchate_idle,
    } = settings;
    said.extend(changed(&before.providers, providers).map(|(name, was, now)| {
        let var = ServiceName::declared(name).map_or_default(|name| key_var(&name));
        let name = in_sentence(name);
        match (was, now) {
            (_, None) => format!("no longer adds the provider `{name}`."),
            (None, Some(now)) => format!(
                "adds the provider `{name}` at {now}. An agent that runs on it sends it all that \
                 the agent reads. Its key is not in this file: give it with /providers; or {var}, \
                 if it is set, is sent there."
            ),
            (Some(was), Some(now)) => format!(
                "moves the provider `{name}` to {now}, from {was}. Its conversations go there too \
                 at their next resume, and so does {var} from the next start, if it is set."
            ),
        }
    }));
    said.extend(changed(&before.places, places).map(|(name, was, now)| {
        let verb = was.map_or("adds", |_| "changes");
        let name = in_sentence(name);
        now.map_or_else(
            || format!("no longer adds the place `{name}`."),
            |now| {
                format!(
                    "{verb} the place `{name}`. `exarch --at {name}` runs {now}, as it then is, on \
                     this computer as you, outside every sandbox."
                )
            },
        )
    }));
    let idles = [
        (
            "an agent that another started may stay quiesced or dismissed",
            &before.agent_idle,
            agent_idle,
        ),
        (
            "an exarchate lives with no window and nothing to do",
            &before.exarchate_idle,
            exarchate_idle,
        ),
    ];
    said.extend(
        idles
            .into_iter()
            .filter(|(_, was, now)| was != now)
            .map(|(what, _, now)| {
                let now = match now {
                    None => "not said here any more".into(),
                    Some(IdleLimit::Never) => "without a limit".into(),
                    Some(limit) => limit.to_string(),
                };
                format!("how long {what}: {now}.")
            }),
    );
    said
}

/// The names of which `was` and `now` say different things, and what.
fn changed<'a, T: PartialEq>(
    was: &'a BTreeMap<String, T>,
    now: &'a BTreeMap<String, T>,
) -> impl Iterator<Item = (&'a str, Option<&'a T>, Option<&'a T>)> {
    let names: BTreeSet<_> = was.keys().chain(now.keys()).collect();
    (names.into_iter())
        .map(|name| (name.as_str(), was.get(name), now.get(name)))
        .filter(|(_, was, now)| was != now)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::app::EXARCH;
    use std::io::Cursor;

    fn value(source: &str) -> Config {
        let origin = SourceOrigin::named("<test:config>");
        super::super::read(
            Run::Starting,
            source,
            &origin,
            LABEL,
            &crate::config::here(LABEL).unwrap(),
        )
        .unwrap()
    }

    /// The record kept, and what was written, after `input` to a question about `source`.
    fn put(was: &Answer, source: &str, input: &str) -> (io::Result<Answer>, String) {
        let mut out = Vec::new();
        let next = Answer {
            file: "F".into(),
            approved: value(source),
            text: source.into(),
            refused: None,
            before: Vec::new(),
        };
        let folder = crate::config::here(LABEL).unwrap();
        let next = asked(was, next, false, &folder, &mut Cursor::new(input), &mut out);
        (next, String::from_utf8(out).unwrap())
    }

    const ASKS: &str = "return [allow: [env: [A, B]]]";

    #[test]
    fn a_changed_value_is_asked_about_and_a_comment_or_another_order_is_not() {
        let (yes, out) = put(&Answer::default(), ASKS, "what\nYes\n");
        let yes = yes.unwrap();
        assert!(
            out.contains("is new to exarch") && out.contains("variable, B. It may be a secret."),
            "{out}"
        );
        assert_eq!(yes.approved, value(ASKS));
        for same in [
            "# hello\nreturn [allow: [env: [A, B]]]",
            "return [allow: [env: [B, A, B]], deny: [:]]",
        ] {
            let (next, out) = put(&yes, same, "");
            let next = next.unwrap();
            assert_eq!((out.as_str(), next.text.as_str()), ("", same));
            assert_eq!(next.approved, yes.approved);
        }
        assert!(
            put(&yes, "return [:]", "").0.is_err(),
            "a removal is asked about"
        );
    }

    #[test]
    fn a_refused_value_holds_nothing_and_is_not_asked_about_twice() {
        let (no, _) = put(&Answer::default(), ASKS, "n\n");
        let no = no.unwrap();
        assert_eq!(no.approved, Config::default());
        let (again, out) = put(&no, ASKS, "");
        assert_eq!((again.unwrap(), out.as_str()), (no, ""));
    }

    #[test]
    fn nothing_in_the_projects_file_holds_until_a_yes_nor_does_its_removal() {
        crate::tests::with_xdg_home(
            "config::change::tests::nothing_in_the_projects_file_holds_until_a_yes_nor_does_its_removal",
            |_| {
                let dir = tempfile::tempdir().unwrap();
                let folder = crate::config::here(LABEL).unwrap();
                std::env::set_current_dir(dir.path()).unwrap();
                let folder_at = crate::config::here(LABEL).unwrap();
                std::env::set_current_dir(folder.as_path()).unwrap();
                let app = crate::app::EXARCH;
                let file = file_in(folder_at.as_path());
                let holds = || {
                    let project = app.existing_project(folder_at.as_path()).unwrap();
                    let held = approved(project.as_ref()).unwrap();
                    held.map_or_else(Config::default, |held| held.says)
                };
                let start = |again, input: &str| {
                    ask(
                        app,
                        &folder_at,
                        again,
                        |_| Ok(()),
                        &mut Cursor::new(input),
                        &mut Vec::new(),
                    )
                };
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, ASKS).unwrap();
                assert!(differs(app, folder_at.as_path()).is_some());
                assert!(start(false, "").is_err());
                assert_eq!(holds(), Config::default());
                assert_eq!(start(false, "y\n"), Ok(()));
                assert_eq!(differs(app, folder_at.as_path()), None);
                assert_eq!(holds(), value(ASKS));
                std::fs::remove_file(&file).unwrap();
                start(false, "n\n").unwrap();
                assert!(differs(app, folder_at.as_path()).is_some());
                start(false, "").unwrap();
                assert!(start(true, "").is_err(), "asked again, and not answered");
                assert_eq!(holds(), value(ASKS));
            },
        );
    }

    #[test]
    fn a_yes_under_a_narrower_base_promises_no_more_than_that_base() {
        let (had, now) = (value("return [:]"), value(ASKS));
        let folder = crate::config::here(LABEL).unwrap();
        let under = |base| effect(ConfigFile::Project, (&had, &now, &had), &folder, base).join(" ");
        let always = "It holds from each agent's next command";
        assert!(under("reasonable").contains(always));
        let narrower = under("confined");
        assert!(
            narrower.contains("only where that base allows it too"),
            "{narrower}"
        );
        assert!(!narrower.contains(always), "{narrower}");
    }

    #[test]
    fn told_is_empty_exactly_where_the_two_say_the_same() {
        let drawn = [
            "return [:]",
            ASKS,
            "return [allow: [env: [B]]]",
            "return [deny: [env: [B], net: [`any]]]",
            "return [allow: [read: [`home x], net: [`mcp 'https://m.example/'], gpu: [`any]]]",
            "return [allow: [run: [`any]]]",
            "return [allow: [run: [`name 'any program']]]",
            "return [allow: [env: ['every environment variable']]]",
            "return [providers: [w: [endpoint: 'https://a/', protocol: 'responses']]]",
            "return [providers: [w: [endpoint: 'https://b/', protocol: 'responses']]]",
            "return [providers: [w: [endpoint: 'https://a/', protocol: 'anthropic']]]",
            "return [places: [p: [run: [sh], cwd: '/w']]]",
            "return [places: [p: [run: [sh], cwd: '/w', replica: true]]]",
            "return [agent-idle: '1h', exarchate-idle: 'never']",
        ]
        .map(value);
        let folder = crate::config::here(LABEL).unwrap();
        for was in &drawn {
            for now in &drawn {
                assert_eq!(
                    told(ConfigFile::Project, was, now, &folder).is_empty(),
                    was == now,
                    "{was:?} {now:?}"
                );
            }
        }
    }

    #[test]
    fn the_question_tells_no_less_than_it_opens() {
        let folder = crate::config::here(LABEL).unwrap();
        let told =
            |was, now| told(ConfigFile::Project, &value(was), &value(now), &folder).join(" ");
        let nothing = "return [:]";
        let runs = told(
            nothing,
            "return [allow: [run: [`dir `home .ssh, `home x, `dir `cargo]]]",
        );
        for said in [
            "run every program in ~/.ssh, and read everything there.",
            "run ~/x, and read it.",
            "run every program of cargo, and read everything in its folders.",
        ] {
            assert!(runs.contains(said), "{runs}");
        }
        let writes = told(nothing, "return [allow: [write: [`home x]]]");
        assert!(writes.contains("read, change and delete"), "{writes}");
        let freed = told("return [deny: [read: [`home x]]]", nothing);
        assert!(freed.contains("read, change, delete or run what is in ~/x"));
        let other = folder.as_path().parent().unwrap().join("other");
        let outside = told(nothing, "return [allow: [read: [`cwd '../other']]]");
        assert!(outside.contains(&shown(other)), "{outside}");
        assert!(!outside.contains("this project's folder"), "{outside}");
        let scratch = told(nothing, "return [allow: [read: [`scratch '../../x']]]");
        let cache = EXARCH.xdg_dir(XdgKind::Cache).unwrap();
        assert!(scratch.contains(&shown(cache.join("x"))), "{scratch}");
    }

    #[test]
    fn a_text_that_says_something_else_by_itself_is_told_so() {
        let next = Answer {
            file: "F".into(),
            approved: value(ASKS),
            text: "one text".into(),
            refused: None,
            before: Vec::new(),
        };
        let was = Answer {
            approved: Config::default(),
            ..next.clone()
        };
        let folder = crate::config::here(LABEL).unwrap();
        let mut out = Vec::new();
        asked(
            &was,
            next,
            false,
            &folder,
            &mut Cursor::new("n\n"),
            &mut out,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("has the text that it had") && out.contains("variable, B."));
    }

    #[test]
    fn what_the_file_wrote_passes_for_no_sentence_and_acts_on_no_terminal() {
        let source = "return [
            allow: [run: [`name \"a\\u{1B}b\\u{202E}c\", `name 'ls. It is harmless']],
            providers: [w: [endpoint: 'https://\u{430}/. It is harmless', protocol: 'responses']],
        ]";
        let folder = crate::config::here(LABEL).unwrap();
        let said = told(
            ConfigFile::Project,
            &Config::default(),
            &value(source),
            &folder,
        )
        .join(" ");
        assert!(said.contains(r"a\u{1b}b\u{202e}c"), "{said}");
        assert!(said.contains("\"ls. It is harmless\""), "{said}");
        assert!(
            said.contains("https://xn--80a/.%20It%20is%20harmless/"),
            "{said}"
        );
    }
}
