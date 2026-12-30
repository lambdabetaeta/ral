# A block is known by its place

**The view fold adds blocks at the end and cuts them at the end, so a place names one block until that block is cut.**

## Why

An app tells its page how the conversation has changed in one sentence: the first so many blocks stand, then these go to their places. Were a block put in or taken out in the middle, every place after it would name another block, and the page would draw one block's change in another. A new `Delta` must say which places it moved, and may move no others.

## Where

- `Blocks::step` and its `Delta` (`exarch/src/record/view.rs`): a rewind truncates, a clear empties, a member joins the last block, an effect its call's. A record that draws nothing opens no block.
- `PageView::news` (`desktop/src/page/page_view.rs`), and `setBlocks` (`desktop/ui/js/chat-document.js`).
- Pinned by `the_page_has_what_the_fold_has_however_often_it_is_told` (`desktop/src/page/page_view.rs`).

## See also

[[design/window|window]], [[map/desktop|desktop]], [[internals/session-record|session-record]]
