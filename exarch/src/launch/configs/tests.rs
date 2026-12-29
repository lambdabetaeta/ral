use super::*;
use crate::agent::testkit::{test_propose, view_text};
use crate::agent::{Agent, TestLaunch};
use crate::app::{EXARCH, Scratch};
use crate::bus::commits;
use crate::config::change::approved;
use crate::provider::credential::CredentialStore;
use crate::record::{Control, LocalControl, Record};
use ral_core::authority::grant::value::Grant;
use ral_core::io::terminal::TerminalState;
use ral_core::path::CwdPath;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const GIVES: &str = "return [allow: [env: [EXARCH_GIVEN]]]";

/// A root, and the configs of a project below `home`.
fn exarchate(home: &Path) -> (Configs, Agent, PathBuf) {
    // The base reads the config folder, which lies in the home.
    for var in ["HOME", "USERPROFILE"] {
        // SAFETY: the one test of its process, before any engine starts.
        unsafe { std::env::set_var(var, home) };
    }
    let folder = home.join("shop");
    std::fs::create_dir_all(folder.join(".exarch")).unwrap();
    let product = &crate::product::EXARCH_PRODUCT;
    let cwd = CwdPath::new(folder.clone()).unwrap();
    let mut sandbox = Sandbox::for_test("reasonable");
    sandbox.cwd = cwd.clone();
    let scratch = Scratch::for_test(EXARCH, "configs").unwrap();
    let floor = ral_core::Runtime::bare(TerminalState::default()).unwrap();
    let configs = Configs {
        product,
        sandbox,
        scratch: scratch.spelling().to_owned(),
        baseline: floor.baseline().clone(),
        account_store: product.accounts(Some(&cwd), None).unwrap(),
        stores: ProviderStores::offline_for_test(CredentialStore::default()),
    };
    let mut launch = TestLaunch::new("system");
    launch.policy.propose = Some(test_propose());
    let root = Agent::for_test_with(launch).unwrap();
    (configs, root, folder.join(".exarch/config.ral"))
}

fn propose(configs: &Configs, root: &Agent, of: ConfigFile, text: &str) -> Result<u64, String> {
    let proposal = configs.propose(of, text.into(), "why".into(), "m".into())?;
    (root.address().as_owner())
        .control(LocalControl::Proposed(Some(Box::new(proposal))), Vec::new())
        .unwrap();
    Ok(waiting(root).expect("it waits"))
}

fn waiting(root: &Agent) -> Option<u64> {
    let asked = root.fleet.log.proposal(root.id());
    asked.map(|(line, _)| line)
}

fn answer(
    configs: &mut Configs,
    root: &Agent,
    line: u64,
    yes: bool,
) -> Result<Option<u64>, String> {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let window = "a".repeat(32).parse().expect("a token");
    let action = NUMBER.fetch_add(1, Ordering::Relaxed);
    let id = ActionId { window, action };
    configs.answer(&root.fleet, id, (root.id(), line), yes)
}

fn yes(configs: &mut Configs, root: &Agent, of: ConfigFile, text: &str) {
    let line = propose(configs, root, of, text).unwrap();
    answer(configs, root, line, true).unwrap();
}

/// The last thing posted to `root`.
fn told(root: &Agent) -> String {
    let last = root.address().inspect(|view| {
        let posts = view.mail().pending();
        posts.last().map(|(_, post)| post.text.clone())
    });
    last.unwrap().expect("it was told")
}

fn kept(configs: &Configs) -> Option<Stated> {
    let project = EXARCH.existing_project(configs.sandbox.cwd.as_path());
    approved(project.unwrap().as_ref()).unwrap()
}

fn text_of(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_default()
}

fn sandboxed(root: &Agent) -> usize {
    (commits(root.emitter()).into_iter())
        .flat_map(crate::record::Commit::into_records)
        .filter(|record| matches!(record.value(), Record::Control(Control::Sandboxed(_))))
        .count()
}

/// A file below `home`, and the text that denies reading it.
fn secret(home: &Path) -> (PathBuf, String) {
    let file = home.join("secret");
    std::fs::write(&file, "text").unwrap();
    let denies = format!("return [deny: [read: [`absolute '{}']]]", shown(&file));
    (file, denies)
}

#[test]
fn a_yes_writes_the_file_and_the_approved_copy_and_a_no_writes_nothing() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_yes_writes_the_file_and_the_approved_copy_and_a_no_writes_nothing",
        |home| {
            let (mut configs, mut root, file) = exarchate(home);
            let (secret, denies) = secret(home);
            let older = propose(&configs, &root, ConfigFile::Project, GIVES).unwrap();
            let line = propose(&configs, &root, ConfigFile::Project, &denies).unwrap();
            assert!(answer(&mut configs, &root, older, true).is_err());
            assert_eq!(waiting(&root), Some(line));
            answer(&mut configs, &root, line, false).unwrap();
            assert!(answer(&mut configs, &root, line, true).is_err());
            assert!(told(&root).contains("said no"));
            assert!(text_of(&file).is_empty() && kept(&configs).is_none());
            assert_eq!((waiting(&root), sandboxed(&root)), (None, 0));

            yes(&mut configs, &root, ConfigFile::Project, &denies);
            assert!(told(&root).contains("said yes"), "{}", told(&root));
            assert_eq!(text_of(&file), denies);
            assert_ne!(kept(&configs).unwrap().says.grant, Grant::default());
            assert_eq!((waiting(&root), sandboxed(&root)), (None, 1));
            assert!(view_text(&mut root, &secret).is_err());

            yes(&mut configs, &root, ConfigFile::Global, GIVES);
            let global = change::global_file(EXARCH).unwrap();
            assert_eq!(global.read().unwrap().as_deref(), Some(GIVES));
            assert_eq!(configs.account_store.stated().unwrap().len(), 2);
        },
    );
}

#[test]
fn nothing_is_written_over_what_has_changed_since_it_was_asked() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::nothing_is_written_over_what_has_changed_since_it_was_asked",
        |home| {
            let (mut configs, root, file) = exarchate(home);
            let global = change::global_file(EXARCH).unwrap();
            let refused = |configs: &mut Configs, line| {
                answer(configs, &root, line, true).unwrap();
                assert!(told(&root).contains("does not hold"), "{}", told(&root));
                assert_eq!(sandboxed(&root), 0);
            };

            let line = propose(&configs, &root, ConfigFile::Project, GIVES).unwrap();
            std::fs::write(&file, "return [:]").unwrap();
            refused(&mut configs, line);
            assert!(text_of(&file) == "return [:]" && kept(&configs).is_none());
            std::fs::remove_file(&file).unwrap();

            let line = propose(&configs, &root, ConfigFile::Global, GIVES).unwrap();
            global.replace("return [:]").unwrap();
            refused(&mut configs, line);
            assert_eq!(global.read().unwrap().as_deref(), Some("return [:]"));

            // The other file, as the exarchate has it, contradicts.
            let provider = |at: &str| {
                format!("return [providers: [w: [endpoint: '{at}', protocol: 'responses']]]")
            };
            let ours = provider("https://a.example/");
            let line = propose(&configs, &root, ConfigFile::Project, &ours).unwrap();
            let theirs = provider("https://b.example/");
            let origin = ral_core::source::SourceOrigin::named("<test>");
            let cwd = configs.sandbox.cwd.clone();
            let make = crate::config::Run::Starting;
            let says = crate::config::read(make, &theirs, &origin, "other", &cwd).unwrap();
            let other = Stated {
                path: global.path().to_owned(),
                says,
                before: Vec::new(),
            };
            configs.account_store.restate(Ok(vec![other]));
            refused(&mut configs, line);
            assert!(text_of(&file).is_empty() && kept(&configs).is_none());
            configs.account_store.restate(Ok(Vec::new()));

            let line = propose(&configs, &root, ConfigFile::Project, GIVES).unwrap();
            let now = Stated {
                path: file.clone(),
                says: crate::config::Config::default(),
                before: Vec::new(),
            };
            change::write(EXARCH, ConfigFile::Project, &cwd, "return [:]", &now).unwrap();
            refused(&mut configs, line);
            assert_eq!(text_of(&file), "return [:]");
        },
    );
}

#[test]
fn a_text_is_shown_against_the_approved_one_and_no_third_is_overwritten() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_text_is_shown_against_the_approved_one_and_no_third_is_overwritten",
        |home| {
            let (mut configs, root, file) = exarchate(home);
            yes(&mut configs, &root, ConfigFile::Project, GIVES);
            let next = "return [allow: [env: [OTHER]]]";
            let ask = |configs: &Configs| {
                configs.propose(ConfigFile::Project, next.into(), "why".into(), "m".into())
            };
            std::fs::write(&file, "return [:]").unwrap();
            let why = ask(&configs).unwrap_err();
            assert!(why.contains("nobody approved"), "{why}");
            std::fs::write(&file, next).unwrap();
            assert_eq!(ask(&configs).unwrap().was, GIVES);
        },
    );
}

#[cfg(unix)]
#[test]
fn a_link_in_the_project_has_nothing_written_elsewhere() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_link_in_the_project_has_nothing_written_elsewhere",
        |home| {
            let (mut configs, mut root, file) = exarchate(home);
            let (secret, denies) = secret(home);
            let outside = home.join("outside");
            std::fs::create_dir(&outside).unwrap();
            let target = outside.join("config.ral");
            std::fs::write(&target, "").unwrap();
            let dir = file.parent().unwrap();
            for (at, to) in [(&file, &target), (&dir.to_path_buf(), &outside)] {
                // Laid after it was asked.
                let line = propose(&configs, &root, ConfigFile::Project, &denies).unwrap();
                if at.is_dir() {
                    std::fs::remove_dir_all(at).unwrap();
                }
                std::os::unix::fs::symlink(to, at).unwrap();
                answer(&mut configs, &root, line, true).unwrap();
                assert!(told(&root).contains("does not hold"), "{}", told(&root));
                assert!(text_of(&target).is_empty() && kept(&configs).is_none());
                assert!(view_text(&mut root, &secret).is_ok());
                std::fs::remove_file(at).unwrap();
            }
        },
    );
}

#[test]
fn a_global_text_is_asked_about_only_if_it_says_the_same_everywhere() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_global_text_is_asked_about_only_if_it_says_the_same_everywhere",
        |home| {
            let (mut configs, root, _) = exarchate(home);
            let provider = |at: &str| {
                format!("return [providers: [w: [endpoint: '{at}', protocol: 'responses']]]")
            };
            let ours = provider("https://a.example/");
            yes(&mut configs, &root, ConfigFile::Project, &ours);
            let ask = |text: &str| {
                configs.propose(ConfigFile::Global, text.into(), "why".into(), "m".into())
            };
            for (text, why) in [
                ("return [allow: [read: [`absolute !{cwd}]]]", "denied"),
                ("return [allow: [read: [~/x]]]", "no `~`"),
                (&*provider("https://b.example/"), "w"),
                ("return [:] # \u{202E}", "does not show"),
            ] {
                let said = ask(text).unwrap_err();
                assert!(said.contains(why), "{text}: {said}");
            }
            let does = ask("return [allow: [read: [`cwd ., `cwd '../x']]]")
                .unwrap()
                .does;
            let does = does.join(" ");
            for words in [
                "read what is in the folder of whatever project you start in.",
                "read what is in ../x from the folder of whatever project you start in.",
            ] {
                assert!(does.contains(words), "{does}");
            }
        },
    );
}

#[cfg(unix)]
#[test]
fn a_link_where_an_agent_once_wrote_leads_no_later_grant() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_link_where_an_agent_once_wrote_leads_no_later_grant",
        |home| {
            let (mut configs, root, file) = exarchate(home);
            // The default base writes under /tmp, where the test lives, whatever `before` says.
            configs.sandbox.base = "read-only".into();
            let (written, outside) = (home.join("written"), home.join("outside"));
            std::fs::create_dir(&written).unwrap();
            std::fs::create_dir(&outside).unwrap();
            let link = written.join("link");
            let lay = || std::os::unix::fs::symlink(&outside, &link).unwrap();
            let grant = |key: &str, at: &Path| {
                format!("return [allow: [{key}: [`absolute '{}']]]", shown(at))
            };
            let (writes, reads) = (grant("write", &written), grant("read", &link));
            yes(&mut configs, &root, ConfigFile::Project, &writes);

            let line = propose(&configs, &root, ConfigFile::Project, &reads).unwrap();
            lay();
            answer(&mut configs, &root, line, true).unwrap();
            let said = told(&root);
            assert!(
                said.contains("does not hold") && said.contains("link"),
                "{said}"
            );
            assert_eq!(text_of(&file), writes);
            std::fs::remove_file(&link).unwrap();
            yes(&mut configs, &root, ConfigFile::Project, &reads);
            assert_eq!(text_of(&file), reads);

            lay();
            let mut held = kept(&configs).unwrap();
            let start = |held: &Stated| {
                let config = held.granted().into_iter().collect();
                let sandbox = Sandbox {
                    config,
                    ..configs.sandbox.clone()
                };
                configs.stack(&sandbox)
            };
            let why = start(&held).unwrap_err();
            assert!(why.contains("link"), "{why}");
            held.before = Vec::new();
            start(&held).expect("only `before` refuses it");

            // A place that leads nowhere now ends no start.
            std::fs::remove_file(&link).unwrap();
            std::fs::remove_dir(&written).unwrap();
            std::os::unix::fs::symlink(&written, &written).unwrap();
            let mut held = kept(&configs).unwrap();
            assert_eq!(held.before.len(), 1);
            held.says.grant = Grant::default();
            start(&held).unwrap();
        },
    );
}

#[test]
fn a_proposal_tells_its_agent_nothing_that_the_agent_may_not_read() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_proposal_tells_its_agent_nothing_that_the_agent_may_not_read",
        |home| {
            // SAFETY: the one test of its process, before any engine starts.
            unsafe { std::env::set_var("EXARCH_GIVEN", "marmalade") };
            let (mut configs, _root, _) = exarchate(home);
            let ask = |configs: &Configs, of, text: &str| {
                let asked = configs.propose(of, text.into(), "why".into(), "m".into());
                asked.map(|_| ()).unwrap_err()
            };
            let reads = "return [allow: [env: [!{env}[EXARCH_GIVEN]]]]";
            let why = ask(&configs, ConfigFile::Project, reads);
            assert!(why.contains("is set outside"), "{why}");
            let global = change::global_file(EXARCH).unwrap();
            global.replace("return [marmalade: 1]").unwrap();
            configs.sandbox.base = "confined".into();
            let why = ask(&configs, ConfigFile::Global, "return [:]");
            assert!(why.contains("does not let you read"), "{why}");
        },
    );
}

#[test]
fn a_provider_that_the_exarchate_had_is_used_no_more_once_it_is_moved() {
    crate::tests::with_xdg_home(
        "launch::configs::tests::a_provider_that_the_exarchate_had_is_used_no_more_once_it_is_moved",
        |home| {
            let (mut configs, root, _) = exarchate(home);
            let at = |at: &str| {
                format!("return [providers: [w: [endpoint: '{at}', protocol: 'responses']]]")
            };
            let (old, new) = (at("https://a.example/"), at("https://b.example/"));
            yes(&mut configs, &root, ConfigFile::Project, &old);
            // Another exarchate is told to move it, which this one is not.
            let held = configs.account_store.stated();
            yes(&mut configs, &root, ConfigFile::Project, &new);
            configs.account_store.restate(held);
            let account = crate::provider::identity::Account::declared("w");
            account.save("a-key".into());
            let store = Arc::clone(&configs.stores.store);
            store.lock_ignore_poison().declare(account.clone());
            assert!(account.credential().is_some());
            let more = new.replace("return [", "return [allow: [env: [OTHER]], ");
            yes(&mut configs, &root, ConfigFile::Project, &more);
            assert!(account.credential().is_none());
        },
    );
}
