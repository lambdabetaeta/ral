//! What `/board` shows the person, private posts too.

use crate::board::{Board, Of, Topic};
use crate::card::{Card, Field, FieldVal, Mark, Span};
use crate::failure::BoardFailure;
use crate::record::posting::Posting;
use crate::record::{Audience, PostingId, inert};

const FORMS: &str = "say /board, /board #theme or /board 17; the first two may end in: before 41";

pub(super) fn readout(board: &Board, asked: &str) -> Card {
    read(board, asked).unwrap_or_else(|why| Card(vec![text(&why)]))
}

fn read(board: &Board, asked: &str) -> Result<Card, String> {
    let id = |word: &str| word.parse().map(PostingId).map_err(|_| FORMS);
    let words: Vec<_> = asked.split_whitespace().collect();
    let (of, before) = match *words {
        [ref of @ .., "before", last] => (of, Some(id(last)?)),
        ref of => (of, None),
    };
    let topic = match *of {
        [] => Topic::Of(Of::All),
        [theme] if theme.starts_with('#') => Topic::Of(Of::Tag(theme.into())),
        [one] if before.is_none() => Topic::Id(id(one)?),
        _ => return Err(FORMS.into()),
    };
    let posts = (board.find(None, &topic, before)).map_err(|why| why.to_string())?;
    let said = |post: &Posting| match topic {
        Topic::Id(_) => post.text.clone(),
        _ => post.opening().0,
    };
    let rows = posts.iter().map(|post| row(post, &said(post))).collect();
    let mut marks = vec![Mark::heading("board"), Mark::Fields { rows }];
    match (topic, posts.as_slice()) {
        (Topic::Id(PostingId(id)), []) => return Err(BoardFailure::NoPost(id).to_string()),
        (Topic::Id(_), [post, ..]) => {
            let value = post.value.clone().map(ral_core::Value::from);
            marks.extend(value.map(|value| text(&value.to_string())));
        }
        (_, []) => marks.push(text("no posts")),
        // A full page of `Board::find`.
        (_, [.., last]) if posts.len() == 20 => {
            let theme = asked.split_whitespace().take_while(|w| w.starts_with('#'));
            let theme: String = theme.flat_map(|w| [" ", w]).collect();
            marks.push(text(&format!("older: /board{theme} before {}", last.id)));
        }
        _ => {}
    }
    Ok(Card(marks))
}

fn row(post: &Posting, said: &str) -> Field {
    let mut head = post.name.clone();
    head.extend((post.audience == Audience::Private).then_some(", private"));
    head.extend(post.mentions.keys().flat_map(|name| [" @", name]));
    Field {
        label: post.id.to_string(),
        value: FieldVal::inline(vec![Span::plain(head + "\n" + &inert(said))]),
    }
}

fn text(words: &str) -> Mark {
    let spans = vec![Span::plain(inert(words))];
    Mark::Text { spans }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::posting::draft;

    #[test]
    fn every_form_shows_the_person_its_posts_or_says_why_not() {
        let dir = ral_core::own::OwnDir::for_test("window-board").unwrap();
        let board = Board::new(dir.clone());
        for id in 1..=22 {
            let audience = if id == 1 {
                Audience::Private
            } else {
                Audience::Public
            };
            let post = Posting {
                id: PostingId(id),
                mentions: [("b".into(), crate::record::AgentId::new(2))].into(),
                themes: ["x".into()].into(),
                value: Some(ral_core::data::FOValue::Unit),
                ..draft(audience, "\u{1b}[2J")
            };
            board.post(post, |_| ()).unwrap();
        }
        for (asked, start, end) in [
            ("", "board: 22 a @b", "older: /board before 3"),
            ("#X", "board: 22 a @b", "older: /board #X before 3"),
            ("before 2", "board: 1 a, private @b", "[2J"),
            ("#x before 3", "board: 2 a @b", "[2J"),
            ("1", "board: 1 a, private @b\n [2J", "[2J ()"),
            ("99", "there is no post 99", "may read"),
            ("17 before 3", FORMS, FORMS),
        ] {
            let shown = crate::card::summary_line(&readout(&board, asked));
            assert!(
                shown.starts_with(start) && shown.ends_with(end),
                "{asked}: {shown:?}"
            );
        }
    }
}
