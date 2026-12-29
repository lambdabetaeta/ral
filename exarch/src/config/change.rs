//! A project's config file asks; the copy that was approved holds. That copy lies in the
//! project's folder of exarch's state, where no agent writes.

use super::{Config, Settings, Stated};
use crate::app::{App, BINDING, CONFIG_FILE, EXARCH};
use crate::bus::IdleLimit;
use crate::card::{Diff, Tag};
use crate::provider::ServiceName;
use crate::provider::identity::key_var;
use crate::provider::keychain::Keychain;
use ral_core::authority::grant::freeze::{GrantResolver, PathBase, WrittenPath};
use ral_core::authority::grant::value::{AnyWord, Grant, Item, Server, Side, Target};
use ral_core::data::datum::Datum;
use ral_core::data::json::{from_datum_slice, to_datum_vec};
use ral_core::environ::EnvVars;
use ral_core::own::{OwnDir, read_laid};
use ral_core::path::{CwdPath, Visibility, XdgKind, shown, utf8};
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
    let Answer { file, approved, .. } = answer(project)?;
    let stated = Stated {
        path: file,
        says: approved,
    };
    Ok((stated.says != Config::default()).then_some(stated))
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

/// What `text` of `file`, run in `folder`, says, if that `fits` what else holds.
fn says(
    file: &Path,
    text: &str,
    folder: &CwdPath,
    fits: impl FnOnce(Stated) -> Result<(), String>,
) -> Result<Config, String> {
    if text.is_empty() {
        return Ok(Config::default());
    }
    let origin = SourceFile::new(file).map_err(|why| format!("{LABEL} {why}"))?;
    let says = super::read(text, &SourceOrigin::File(origin), LABEL, folder)?;
    let path = file.to_owned();
    fits(Stated {
        path,
        says: says.clone(),
    })?;
    Ok(says)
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
    let read = written(&file).and_then(|text| Ok((says(&file, &text, folder, fits)?, text)));
    let shown = printable(&shown(&file));
    let failed = |why: io::Error| format!("about {shown}: {why}");
    let (now, text) = match read {
        Ok((_, text)) if text.is_empty() && before == Answer::default() => return Ok(()),
        Ok(read) => read,
        Err(why) => {
            return writeln!(out, "{shown}: {why}\nWhat you approved of it before holds.")
                .map_err(failed);
        }
    };
    let next = Answer {
        file,
        approved: now,
        text,
        refused: None,
    };
    let refused = before.refused.clone().filter(|_| !again);
    let asking = Answer {
        refused,
        ..before.clone()
    };
    let next = asked(&asking, next, folder, lines, out).map_err(failed)?;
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

/// What to keep: `next`, once the person has said yes, or where it says the same as `was`.
fn asked(
    was: &Answer,
    next: Answer,
    folder: &CwdPath,
    lines: &mut impl BufRead,
    out: &mut impl Write,
) -> io::Result<Answer> {
    if next.approved == was.approved {
        let refused = was.refused.clone();
        return Ok(Answer { refused, ..next });
    }
    if was.refused.as_ref() == Some(&next.approved) {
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
    writeln!(out, "{} {heading}", printable(&shown(&next.file)))?;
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
    let mut told = told(&was.approved, &next.approved, folder);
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

/// The place that `written` names in a file of the project in `folder`: itself where `..` may lead
/// out of what the words would say.
fn path(written: &WrittenPath, folder: &CwdPath) -> String {
    let payload = in_sentence(&written.payload);
    let tagged = || format!("`{} {payload}", written.base.tag());
    if written.payload.split(['/', '\\']).any(|part| part == "..") {
        // Every run's scratch lies there.
        let scratch = (EXARCH.xdg_dir(XdgKind::Cache))
            .and_then(|cache| Some(utf8(&cache.join(BINDING).join("run")).ok()?.to_owned()));
        let at = GrantResolver::at(EnvVars::new(), folder.clone()).with_scratch(scratch);
        return (at.resolve_path(written).ok().flatten())
            .map_or_else(tagged, |at| in_sentence(&shown(at.as_str())));
    }
    match (written.base, &*written.payload) {
        (PathBase::Home, "" | ".") => "~".into(),
        (PathBase::Home, _) => format!("~/{payload}"),
        (PathBase::Cwd, "" | ".") => "this project's folder".into(),
        (PathBase::Cwd, _) => format!("{payload} in this project's folder"),
        (PathBase::Absolute, _) => payload,
        _ => tagged(),
    }
}

/// What an agent does, to what, and what that brings with it, up to the end of the sentence.
type Act = (&'static str, String, &'static str);

/// Running reads too.
fn run(target: &Target, folder: &CwdPath) -> Act {
    let (what, brings) = match target {
        Target::Name(name) => (in_sentence(name), ", and read that program."),
        Target::Bundled => ("the tools that ral brings".into(), "."),
        Target::File(file) => (path(file, folder), ", and read it."),
        Target::Dir(dir) => (
            format!("every program in {}", path(dir, folder)),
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
fn acts(side: &Side, [reads, writes, knows]: Words, folder: &CwdPath) -> BTreeSet<Act> {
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
    let online = ("use the network", "in the programs that it runs", ".");
    let sent = ", with the token that you save by `exarch login`. It sees what they send it.";
    let secret = ". It may be a secret.";
    let verb = |kind, verb: &str| ("use", format!("ral's {kind} verb `{verb}"), ".");
    each(read.as_deref(), (reads, "any folder", "."), |at| {
        (reads, path(at, folder), ".")
    })
    .chain(each(write.as_deref(), (writes, "any folder", left), |at| {
        (writes, path(at, folder), left)
    }))
    .chain(each(runs.as_deref(), ("run", "any program", "."), |of| {
        run(of, folder)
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

/// One sentence for each thing that `now` says of the project in `folder` and `was` does not, or
/// the other way round: none exactly where both say the same.
fn told(was: &Config, now: &Config, folder: &CwdPath) -> Vec<String> {
    let Config { grant, settings } = now;
    let Grant { allow, deny } = grant;
    let (had, before) = (&was.grant, &was.settings);
    let mut said = Vec::new();
    let mut tell = |of: &Side, less: &Side, words, sentence: &dyn Fn(&Act) -> String| {
        let new = &acts(of, words, folder) - &acts(less, words, folder);
        said.extend(new.iter().map(sentence));
    };
    tell(allow, &had.allow, GIVEN, &|(act, what, brings)| {
        format!("every agent in this project can {act} {what}{brings}")
    });
    tell(&had.allow, allow, LOST, &|(act, what, _)| {
        format!("no agent in this project can {act} {what} any more, unless the base gives it.")
    });
    tell(deny, &had.deny, DENIED, &|(act, what, _)| {
        format!("no agent in this project can {act} {what}, whatever allows it.")
    });
    tell(&had.deny, deny, DENIED, &|(act, what, _)| {
        format!("every agent in this project is no longer forbidden to {act} {what}.")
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
                 at their next resume, and so does {var}, if it is set."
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
            "an agent that another started may rest",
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
    use std::io::Cursor;

    fn value(source: &str) -> Config {
        let origin = SourceOrigin::named("<test:config>");
        super::super::read(source, &origin, LABEL, &crate::config::here(LABEL).unwrap()).unwrap()
    }

    /// The record kept, and what was written, after `input` to a question about `source`.
    fn put(was: &Answer, source: &str, input: &str) -> (io::Result<Answer>, String) {
        let mut out = Vec::new();
        let next = Answer {
            file: "F".into(),
            approved: value(source),
            text: source.into(),
            refused: None,
        };
        let folder = crate::config::here(LABEL).unwrap();
        let next = asked(was, next, &folder, &mut Cursor::new(input), &mut out);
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
                    told(was, now, &folder).is_empty(),
                    was == now,
                    "{was:?} {now:?}"
                );
            }
        }
    }

    #[test]
    fn the_question_tells_no_less_than_it_opens() {
        let folder = crate::config::here(LABEL).unwrap();
        let told = |was, now| told(&value(was), &value(now), &folder).join(" ");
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
        };
        let was = Answer {
            approved: Config::default(),
            ..next.clone()
        };
        let folder = crate::config::here(LABEL).unwrap();
        let mut out = Vec::new();
        asked(&was, next, &folder, &mut Cursor::new("n\n"), &mut out).unwrap();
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
        let said = told(&Config::default(), &value(source), &folder).join(" ");
        assert!(said.contains(r"a\u{1b}b\u{202e}c"), "{said}");
        assert!(said.contains("\"ls. It is harmless\""), "{said}");
        assert!(
            said.contains("https://xn--80a/.%20It%20is%20harmless/"),
            "{said}"
        );
    }
}
