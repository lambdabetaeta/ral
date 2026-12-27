use super::*;
use crate::shell::runtime::Value;

#[test]
fn host_bindings_keep_the_declared_closed_scheme() {
    use crate::io::terminal::TerminalState;
    let mut shell = crate::test_helper::core_shell();
    let value = Value::from(TerminalState::default().record());
    let scheme = TerminalState::scheme();
    shell.set_var("TERMINAL".into(), value.clone(), scheme.clone());
    assert_eq!(shell.scope_lookup("TERMINAL"), Some(&value));
    assert_eq!(
        shell
            .session_schemes()
            .bindings
            .into_iter()
            .find(|(name, _)| name.as_ref() == "TERMINAL"),
        Some(("TERMINAL".into(), scheme)),
    );
}

#[test]
fn write_sink_preserves_a_tee_prefix_and_a_typed_stream_io_failure() {
    use crate::fact::{IoOperation, IoSubject, Reason, StandardStream};
    use crate::io::{Sink, new_buffer};
    use std::sync::Arc;

    let file = tempfile::NamedTempFile::new().unwrap();
    let read_only = std::fs::File::open(file.path()).unwrap();
    let (prefix, written) = new_buffer();
    let mut sink = Sink::Tee(Box::new(prefix), Box::new(Sink::File(Arc::new(read_only))));
    let scope = crate::process::SessionScope::default().child();
    let Err(Break::Error(error)) =
        Shell::write_sink(&mut sink, &scope, b"prefix", StandardStream::Stdout)
    else {
        panic!("read-only file cannot accept bytes");
    };
    let Reason::Io(failure) = &error.reason else {
        panic!("typed I/O")
    };
    assert_eq!(failure.operation, IoOperation::Write);
    assert_eq!(failure.subject, IoSubject::Stream(StandardStream::Stdout));
    assert_eq!(written.take().bytes, b"prefix");
    assert_eq!(error.hints(), []);
}

#[test]
fn write_sink_keeps_cancellation_owner_instead_of_turning_it_into_io() {
    use crate::fact::StandardStream;
    let session = crate::process::SessionScope::default();
    let owner = session.child();
    let scope = owner.child();
    owner.cancel(CancelCause::Cancelled);
    let (_reader, writer) = crate::process::cloexec_pipe().unwrap();
    let edge = crate::io::Edge::new();
    edge.mark_dead();
    let stage = session.child();
    let mut sink = crate::io::Sink::Pipe {
        writer: std::sync::Arc::new(writer),
        edge,
        stage: stage.clone(),
    };
    let Err(Break::Escape(crate::shell::runtime::Escape::Stopped(stop))) =
        Shell::write_sink(&mut sink, &scope, b"unwritten", StandardStream::Stdout)
    else {
        panic!("cancellation remains a stop")
    };
    assert_eq!(stop.cause, CancelCause::Cancelled);
    assert_eq!(stop.owner, Some(owner.id()));
    stage
        .poll()
        .expect("a pre-existing stop must not strike the stage");
}

#[test]
fn at_site_restores_the_site_on_unwind() {
    use crate::source::{Source, SourceOrigin, Span};
    let mut shell = crate::test_helper::core_shell();
    let source = Source::from_text(SourceOrigin::named("unwind.ral"), "let a = 1\nuse m");
    let (file, _) = shell.register_root(&source);
    let before = shell.call_site();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        shell.at_site("use", Some(Span::new(file, 10, 15)), |shell| {
            assert_eq!(shell.call_site().line, 2, "the site is entered");
            panic!("a judgment panicked");
        })
    }));
    assert!(unwound.is_err());
    assert_eq!(shell.call_site(), before);
}

#[test]
fn with_layer_pops_its_layer_on_unwind() {
    use crate::authority::policy::Layer;
    let mut shell = crate::test_helper::core_shell();
    let depth = shell.dynamic_env.grants.len();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        shell.with_layer(Layer::root(), |shell| {
            assert_eq!(
                shell.dynamic_env.grants.len(),
                depth + 1,
                "the layer is pushed"
            );
            panic!("a checked body panicked");
        })
    }));
    assert!(unwound.is_err());
    assert_eq!(shell.dynamic_env.grants.len(), depth);
}
