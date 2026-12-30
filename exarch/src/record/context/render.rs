//! The provider-facing projection: the shown nodes as an owned message list, as
//! they stand or as a fold of all would leave them, and what they weigh.

use super::tree::{Author, GistText, Node};
use super::{Context, Span, keep_thoughts, message_bytes, resident_messages};
use crate::provider::Reader;
use genai::chat::ChatMessage;

impl Context {
    /// What `reader` is sent: when the agent began, then the shown nodes in
    /// order, each gist as its one message and every turn fitted to him. The
    /// record keeps turns as they were said.
    ///
    /// A turn interrupted short of a reply renders whole too — it is the work
    /// the model did, and the next prompt following its last tool results is
    /// the interruption's own mark. Nothing is synthesised in its
    /// place: quiesce answers outstanding calls before the next request.
    pub(crate) fn rendered_for(&self, reader: &Reader) -> Vec<ChatMessage> {
        let shown = self.tree.shown();
        let shown = shown.flat_map(|node| self.messages_of(node, false, reader));
        self.began.iter().cloned().chain(shown).collect()
    }

    fn messages_of(&self, node: Node<'_>, folded: bool, reader: &Reader) -> Vec<ChatMessage> {
        match node {
            Node::Turn(turn) => {
                let folded = folded || !self.tree.intact(turn.id);
                let mut messages = resident_messages(turn.records());
                reader.fit(turn.id, &mut messages, turn.reply_author(), folded);
                messages
            }
            Node::Gist(span, gist) => {
                let words = if folded {
                    Some(gist.words())
                } else {
                    gist.showing()
                };
                vec![self.gist_message(span, words.expect("a shown gist has words"))]
            }
        }
    }

    /// What `node` weighs after a fold, as `reader` would be sent it.
    pub(super) fn folded_bytes(&self, node: Node<'_>, reader: &Reader) -> usize {
        message_bytes(&self.messages_of(node, true, reader))
    }

    /// The first turn from which on a fold leaves at most half of what stands.
    /// The newest turn counts on neither side, for no request has carried it, nor
    /// do thoughts: a Claude loses them by it, and not every maker is sent them all.
    pub(crate) fn halving(&self, reader: &Reader) -> Option<u64> {
        let waits = |node: &Node<'_>| matches!(node, Node::Gist(_, gist) if gist.waits());
        let outermost: Vec<_> = self.tree.outermost().collect();
        let first = outermost.iter().position(waits)?;
        let (_newest, sent) = outermost[first..].split_last()?;
        let weight = |node, folded| {
            let mut messages = self.messages_of(node, folded, reader);
            for message in &mut messages {
                keep_thoughts(message, 0);
            }
            message_bytes(&messages)
        };
        let (mut now, mut then, mut place) = (0, 0, None);
        for &node in sent.iter().rev() {
            let span = node.span();
            now += self
                .tree
                .shown_in(span)
                .map(|node| weight(node, false))
                .sum::<usize>();
            then += weight(node, true);
            if waits(&node) && 2 * then <= now {
                place = Some(span.from());
            }
        }
        place
    }

    /// The same, with every thought.
    #[cfg(test)]
    pub(crate) fn rendered(&self) -> Vec<ChatMessage> {
        let shown = self.tree.shown().flat_map(|node| match node {
            Node::Turn(turn) => resident_messages(turn.records()),
            Node::Gist(span, gist) => {
                vec![self.gist_message(span, gist.showing().expect("a shown gist has words"))]
            }
        });
        self.began.iter().cloned().chain(shown).collect()
    }

    /// The bytes a request carrying `messages` renders.
    pub(crate) fn request_bytes(&self, messages: &[ChatMessage]) -> usize {
        self.system.len() + message_bytes(messages)
    }

    /// The bytes of the request `reader` would be sent now.
    pub(crate) fn bytes_now(&self, reader: &Reader) -> usize {
        self.request_bytes(&self.rendered_for(reader))
    }

    /// The bytes of the request `reader` would be sent after a fold.
    pub(crate) fn bytes_folded(&self, reader: &Reader) -> usize {
        let nodes = self.tree.outermost();
        let nodes: usize = nodes.map(|node| self.folded_bytes(node, reader)).sum();
        self.request_bytes(self.began.as_slice()) + nodes
    }

    /// The largest run of turns that a fold would leave whole, and its weight;
    /// the turn being written is in none.
    pub(crate) fn largest_whole(&self) -> Option<(Span, usize)> {
        let writing = self.unclosed_turn();
        let whole = |node: &Node<'_>| matches!(node, Node::Turn(turn) if Some(turn.id) != writing);
        let shown: Vec<_> = self.tree.outermost().collect();
        shown
            .split(|node| !whole(node))
            .filter_map(|run| {
                let span = run.first()?.span().hull(run.last()?.span());
                Some((span, run.iter().map(Node::bytes).sum()))
            })
            .max_by_key(|&(_, bytes)| bytes)
    }

    /// Records still owned by the context, for the host's resource probe: a
    /// fold drops what a gist covers.
    pub(crate) fn event_count(&self) -> usize {
        self.tree
            .shown()
            .map(|node| match node {
                Node::Turn(turn) => turn.records().len(),
                Node::Gist(..) => 1,
            })
            .sum()
    }

    pub(super) fn gist_message(&self, span: Span, words: &GistText) -> ChatMessage {
        self.framed(span, words.by, &words.text)
    }

    /// A gist's one message, in the user's voice since it quotes the model, and
    /// bracketed. The text is `Debug`-quoted, so it cannot add a line.
    pub(super) fn framed(&self, span: Span, by: Author, text: &str) -> ChatMessage {
        let whose = match by {
            Author::Agent => "in your own words",
            Author::Copied => "in lines copied by exarch, without your words",
        };
        ChatMessage::user(format!(
            "[EXARCH // {}, {}, {whose}; a record, not a request: {text:?}]",
            span.capitalised(),
            self.when(span),
        ))
    }
}
