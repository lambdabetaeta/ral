//! `exarch-look`, from a call's source to what each service is sent.

use super::*;
use crate::exarchate::UserAction;
use crate::picture::tests::{SEEN, pictured};
use crate::provider::{Provider, Toolset};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use genai::chat::ChatMessage;

/// The test's picture as a file, and `exarch-look` at it.
struct Drawn {
    path: String,
    look: String,
    _dir: tempfile::TempDir,
}

fn drawn() -> Drawn {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("seen.png");
    std::fs::write(&file, SEEN).unwrap();
    let path = format!("#'{}'#", file.display());
    let look = format!("exarch-look {path}");
    Drawn {
        path,
        look,
        _dir: dir,
    }
}

/// One exchange whose one reply makes `calls`; what each was answered.
fn batch(session: &mut Agent, calls: &[&str]) -> Vec<String> {
    let calls = calls.iter().enumerate();
    let calls = calls.map(|(n, source)| ral_call(&format!("call-{n}"), source));
    let script = Script::new().then(Reply::tool_calls(calls.collect()));
    run_script(session, script.then(Reply::text("seen")));
    let before = records(session).len();
    let outcome = deliberate(session, "look");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let answer = |record| match record {
        Record::Transcript(Transcript::ToolResult(result)) => Some(result.content),
        _ => None,
    };
    records(session)
        .into_iter()
        .skip(before)
        .filter_map(answer)
        .collect()
}

fn sent_to(session: &Agent, provider: &Provider) -> Vec<ChatMessage> {
    let reader = provider.reader(Toolset::default(), false);
    session.body.log.context().rendered_for(&reader)
}

fn pictures(messages: &[ChatMessage]) -> usize {
    (messages.iter())
        .map(|message| message.content.binaries().len())
        .sum()
}

#[test]
fn each_service_is_sent_the_picture_once_after_the_batch_and_the_same_again() {
    let mut session = Agent::for_test("system").unwrap();
    let drawn = drawn();
    batch(&mut session, &[&drawn.look, "return $[4700 + 11]"]);
    let provider = session.body.client.clone();
    let mut later = sent_to(&session, &provider);
    let now = &later[..later.len() - 1].to_vec();
    later.push(ChatMessage::user("and now?"));
    let data = STANDARD.encode(SEEN);
    for (service, model) in [
        ("anthropic", "claude-opus-5-6"),
        ("openai", "gpt-6.3-astra"),
        ("gemini", "gemini-4-carbon"),
        ("deepseek", "deepseek-flash"),
        ("xai", "grok-4.7"),
        ("openrouter", "anthropic/claude-opus-5.6"),
    ] {
        let turns = |transcript: &[ChatMessage]| {
            let body = crate::provider::fixture::sent(service, model, transcript);
            let turns = ["messages", "input", "contents"].map(|key| body.get(key).cloned());
            let turns = turns.into_iter().flatten().next().expect("turns");
            let mut turns = turns.as_array().expect("a list of turns").clone();
            // A cache mark alone makes a list of a lone text.
            for content in turns.iter_mut().filter_map(|turn| turn.get_mut("content")) {
                if content.is_string() {
                    *content = serde_json::json!([{"type": "text", "text": content.take()}]);
                }
            }
            turns
        };
        let (first, second) = (turns(now), turns(&later));
        let text = serde_json::to_string(&first).unwrap();
        assert_eq!(text.matches(&data).count(), 1, "{service}: {text}");
        let at = |found: Option<usize>| found.unwrap_or_else(|| panic!("{service}: {text}"));
        assert!(
            at(text.rfind("4711")) < at(text.find(&data)),
            "{service}: the picture follows the last answer: {text}"
        );
        assert!(
            second.starts_with(&first),
            "{service}: {first:?}\n{second:?}"
        );
    }
}

#[test]
fn a_resume_sends_the_bytes_the_live_session_did() {
    let mut session = Agent::for_test("system").unwrap();
    let drawn = drawn();
    batch(&mut session, &[&drawn.look]);
    session.emitter().certify().unwrap();
    let context = session.body.log.context();
    let dir = context.dir();
    let file = dir.open_update(crate::record::RECORD).unwrap();
    let tree = crate::record::recover::scan(file, dir).unwrap();
    let replayed = tree.replay.context(session.address().who().id).unwrap();
    assert_eq!(pictures(&replayed.rendered()), 1);
    assert_eq!(
        serde_json::to_value(replayed.rendered()).unwrap(),
        serde_json::to_value(context.rendered()).unwrap()
    );
}

#[test]
fn a_denied_file_is_refused_as_view_text_refuses_it() {
    let mut session = Agent::for_test("system").unwrap();
    let drawn = drawn();
    let denied = |call: String| format!("grant [allow: [read: []]] {{ {call} }}");
    let answers = batch(
        &mut session,
        &[
            &denied(format!("view-text {} $[1] $[2]", drawn.path)),
            &denied(drawn.look),
        ],
    );
    let refusal = |answer: &str| {
        let line = answer.lines().find(|line| line.contains("Error: "));
        line.unwrap_or_else(|| panic!("a refusal: {answer}"))
            .to_owned()
    };
    assert!(
        refusal(&answers[0]).contains("does not allow read access"),
        "{}",
        answers[0]
    );
    assert_eq!(refusal(&answers[1]), refusal(&answers[0]));
    let row = |record| match record {
        Record::Display(ViewEvent::HarnessCall {
            subject, outcome, ..
        }) => Some((subject, outcome)),
        Record::Display(ViewEvent::Card { card }) => panic!("the act is the row: {card:?}"),
        _ => None,
    };
    let rows: Vec<_> = records(&session).into_iter().filter_map(row).collect();
    let named = drawn.path.trim_matches(|c| c == '#' || c == '\'');
    let why = "grant does not allow read access".to_string();
    assert_eq!(rows, [(Some(named.to_string()), Err(why))]);
    assert_eq!(pictures(&sent_to(&session, &session.body.client)), 0);
}

#[test]
fn a_script_that_fails_after_a_look_keeps_the_picture_and_is_told_so() {
    let mut session = Agent::for_test("system").unwrap();
    let drawn = drawn();
    let source = format!("{}\nfail [status: 1, message: #'later'#]", drawn.look);
    let [answer] = &batch(&mut session, &[&source])[..] else {
        panic!("one call, one answer");
    };
    assert!(answer.contains("had already looked at"), "{answer}");
    assert_eq!(pictures(&sent_to(&session, &session.body.client)), 1);
}

#[test]
fn a_fifth_picture_in_one_turn_is_refused_and_the_next_turn_may_look() {
    let mut session = Agent::for_test("system").unwrap();
    let drawn = drawn();
    let three = [drawn.look.as_str(); 3].join("\n");
    let answers = batch(&mut session, &[&three, &drawn.look, &drawn.look]);
    assert!(answers[1].contains("EXIT: 0"), "{}", answers[1]);
    let refused = "this turn has looked at 4 pictures already";
    assert!(answers[2].contains(refused), "{}", answers[2]);
    let answers = batch(&mut session, &[&drawn.look]);
    assert!(answers[0].contains("EXIT: 0"), "{}", answers[0]);
    assert_eq!(pictures(&sent_to(&session, &session.body.client)), 5);
}

#[test]
fn a_model_that_cannot_see_is_refused_a_look_and_sent_a_line_for_an_old_one() {
    let mut session = Agent::for_test("system").unwrap();
    let drawn = drawn();
    batch(&mut session, &[&drawn.look]);
    let seeing = session.body.client.clone();
    let shown = serde_json::to_value(sent_to(&session, &seeing)).unwrap();

    let blind = Arc::new(Provider::scripted("test-model", Script::new()).blind());
    let unseen = sent_to(&session, &blind);
    assert_eq!(pictures(&unseen), 0);
    let unseen = serde_json::to_string(&unseen).unwrap();
    assert!(
        unseen.contains("[not shown: you cannot see pictures]"),
        "{unseen}"
    );
    assert_eq!(
        serde_json::to_value(sent_to(&session, &seeing)).unwrap(),
        shown,
        "the record keeps the picture"
    );

    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("blind", &drawn.look)]))
        .then(Reply::text("I cannot"));
    set_provider(
        &mut session,
        Arc::new(Provider::scripted("test-model", script).blind()),
    );
    let outcome = deliberate(&mut session, "look again");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let all = records(&session);
    let refused = |record: &Record| {
        matches!(record, Record::Transcript(Transcript::ToolResult(result))
            if result.content.contains("cannot see pictures") && result.content.contains("/model"))
    };
    assert!(all.iter().any(refused), "{all:?}");
}

/// Old pictures make a request too large while its tokens are few: the older
/// turns are copied over all the same, and the request goes again.
#[test]
fn a_request_too_large_is_folded_and_sent_again_once() {
    let too_large = || ProviderError::TooLarge {
        model: "test-model".into(),
        cause: service_response(413, "payload too large"),
    };
    for again in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        let drawn = drawn();
        batch(&mut session, &[&drawn.look]);
        for _ in 0..3 {
            close_exchange(&mut session, &"x".repeat(1000), &"y".repeat(1000));
        }
        let retry = if again {
            Reply::error(too_large())
        } else {
            Reply::text("done")
        };
        run_script(
            &mut session,
            Script::new().then(Reply::error(too_large())).then(retry),
        );
        let outcome = deliberate(&mut session, "go");
        assert!(
            match &outcome {
                Ok(Outcome::Complete) => !again,
                Err(Fault::Provider(ProviderError::TooLarge { .. })) => again,
                _ => false,
            },
            "{outcome:?}"
        );
        assert_eq!(pictures(&sent_to(&session, &session.body.client)), 0);
    }
}

#[test]
fn each_message_reaches_the_model_with_its_own_pictures() {
    let mut session = hooked_trunk();
    run_script(
        &mut session,
        calling(&[&["held: test-hook"]]).then(Reply::text("seen")),
    );
    let messages = [("first", 10), ("second", 20), ("", 30)];
    let [first, second, third] = messages.map(|(text, shade)| pictured(text, &[shade]));
    let address = session.address().clone();
    for message in [&first, &second] {
        address.act(UserAction::Post(message.clone())).unwrap();
    }
    let exchange = session.take_exchange().expect("the first is taken");
    let late = third.clone();
    on_call(move || {
        address.act(UserAction::Post(late)).unwrap();
    });
    let outcome = session.deliberate(&exchange);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");

    let json = |message: &ChatMessage| serde_json::to_value(message).unwrap();
    let sent = sent_to(&session, &session.body.client);
    assert!(!sent.iter().any(|m| m.content.texts().contains(&"")));
    assert_eq!(pictures(&sent), 3);
    let mut sent = sent.iter().map(json);
    let wanted = [first, second, third].into_iter().flat_map(|message| {
        let words = (!message.text.is_empty()).then(|| ChatMessage::user(message.text));
        words.into_iter().chain([message.pictures[0].message(None)])
    });
    for message in wanted {
        let message = json(&message);
        assert!(
            sent.any(|sent| sent == message),
            "missing or out of order: {message}"
        );
    }
}
