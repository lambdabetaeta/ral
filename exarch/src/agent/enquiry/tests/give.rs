//! `exarch-give`, from the builtin to the folder of the exarchate.

use super::agents::actor_body;
use super::*;
use crate::agent::testkit::helper_of;
use crate::app::FILES;
use crate::enquiry::Give;
use ral_core::io::TEXT_LIMIT;
use ral_core::path::shown;

fn give(name: &str, bytes: Vec<u8>) -> Request {
    Request::Give(Give {
        name: name.into(),
        bytes: bytes.into(),
    })
}

/// The subject and outcome of each give's row.
fn rows(enquiries: &Dispatch<'_>) -> Vec<(Option<String>, Result<String, String>)> {
    agent_records(enquiries.body.log.emitter())
        .into_iter()
        .filter_map(|record| match record {
            Record::Display(ViewEvent::HarnessCall {
                verb: EnquiryAction::Give,
                subject,
                outcome,
            }) => Some((subject, outcome)),
            _ => None,
        })
        .collect()
}

/// `request` is refused with a row about `subject`, and tells no path of the host.
fn refused(enquiries: &mut Dispatch<'_>, request: Request, subject: Option<&str>) {
    let run = enquiries.fleet.launch.run_dir().path();
    let host = shown(run.file_name().unwrap());
    let before = rows(enquiries).len();
    let told = enquiries.ask(request).unwrap_err().plain();
    let [(about, Err(why))] = &rows(enquiries)[before..] else {
        panic!("one refusal's row: {told}");
    };
    assert_eq!(about.as_deref(), subject, "{told}");
    assert!(!told.contains(&host) && !why.contains(&host), "{told}");
    assert!(enquiries.audit().is_none());
}

#[test]
fn a_given_file_is_kept_whole_and_a_second_of_its_name_beside_it() {
    with_enquiries(|enquiries, _| {
        let made = tempfile::tempdir().unwrap();
        let file = made.path().join("poster.pdf");
        std::fs::write(&file, [0, 159, 255]).unwrap();
        let source = format!("exarch-give #'{}'#", file.display());
        ral_core::carrier::dispatch_to_report(
            &crate::boot::test_transport(),
            ral_core::protocol::Run::captured(
                source.as_str(),
                ral_core::source::SourceOrigin::named("<test>"),
            ),
            enquiries,
            &ral_core::process::SessionScope::default(),
        )
        .expect("an identity engine never disconnects");
        let second = enquiries.ask(give("poster.pdf", vec![2])).unwrap();
        assert_eq!(second, text("poster 2.pdf"));

        let files = enquiries.fleet.launch.run_dir().path().join(FILES);
        let kept = [("poster.pdf", vec![0, 159, 255]), ("poster 2.pdf", vec![2])];
        let told = kept.map(|(name, bytes)| {
            assert_eq!(std::fs::read(files.join(name)).unwrap(), bytes);
            (Some(name.to_owned()), Ok(shown(files.join(name))))
        });
        assert_eq!(rows(enquiries), told);
    });
}

#[test]
fn a_refused_file_has_a_row_and_is_not_kept() {
    with_enquiries(|enquiries, _| {
        let files = enquiries.fleet.launch.run_dir().path().join(FILES);
        for name in ["", ".profile", "a/b.txt", "..", "CON.txt", "a:b", "a\nb"] {
            refused(enquiries, give(name, vec![1]), None);
        }
        let heavy = give("big.bin", vec![0; TEXT_LIMIT + 1]);
        refused(enquiries, heavy, Some("big.bin"));
        assert!(!files.exists());

        // A file where the folder belongs.
        std::fs::write(&files, "").unwrap();
        refused(enquiries, give("a.txt", vec![1]), Some("a.txt"));
        std::fs::remove_file(&files).unwrap();

        std::fs::create_dir(&files).unwrap();
        let held = std::fs::File::create(files.join("held")).unwrap();
        held.set_len(1 << 30).unwrap();
        refused(enquiries, give("a.txt", vec![1]), Some("a.txt"));
        assert!(!files.join("a.txt").exists());
    });
}

#[test]
fn a_helper_may_not_give_a_file() {
    with_spawnable_enquiries(3, |_, fleet, root| {
        let helper = helper_of(&fleet, root, "mid");
        let mut body = actor_body(&fleet, &helper);
        let exchange = ral_core::process::SessionScope::default();
        let mut enquiries = Dispatch::new(
            &mut body,
            &helper.mailbox,
            &fleet,
            &exchange,
            later(),
            false,
        );
        refused(&mut enquiries, give("a.txt", vec![1]), Some("a.txt"));
        assert!(!fleet.launch.run_dir().path().join(FILES).exists());
    });
}
