use either::Either;
use std::num::NonZeroUsize;
use std::sync::Arc;
use triomphe::ThinArc;

/// What a persistent collection is stored in, shared on clone.
#[derive(Debug, Clone)]
pub(super) enum Shared<T, Tree> {
    Empty,
    /// Not empty. One allocation, the length in its header.
    Block(ThinArc<(), T>),
    Tree(Arc<Tree>),
}

impl<T, Tree> Shared<T, Tree> {
    /// `items` in one allocation, and ∅ in none.
    pub(super) fn block(items: impl ExactSizeIterator<Item = T>) -> Self {
        if items.len() == 0 {
            Self::Empty
        } else {
            Self::Block(ThinArc::from_header_and_iter((), items))
        }
    }

    pub(super) fn parts(&self) -> Either<&[T], &Tree> {
        match self {
            Self::Empty => Either::Left(&[]),
            Self::Block(items) => Either::Left(&items.slice),
            Self::Tree(tree) => Either::Right(tree),
        }
    }

    /// The allocation's identity while it lives; `None` for ∅.
    pub(super) fn addr(&self) -> Option<NonZeroUsize> {
        let addr = match self {
            Self::Empty => return None,
            Self::Block(items) => items.slice.as_ptr().addr(),
            Self::Tree(tree) => Arc::as_ptr(tree).addr(),
        };
        NonZeroUsize::new(addr)
    }

    /// As a tree to be changed: O(1) for a tree, and a block's few items collected.
    pub(super) fn tree(&self) -> Tree
    where
        T: Clone,
        Tree: Clone + FromIterator<T>,
    {
        match self.parts() {
            Either::Left(items) => items.iter().cloned().collect(),
            Either::Right(tree) => tree.clone(),
        }
    }
}
