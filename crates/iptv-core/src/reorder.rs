//! Moves in a persisted order that can include absent items.

use crate::organization::Edit;

/// Where a move puts a row: at an index, or a step from where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveTarget {
    Index(usize),
    Step(isize),
}

impl MoveTarget {
    /// The move an edit asks for: Earlier and Later are a step, First and
    /// Last an end. Any other edit is not a move.
    pub fn of(edit: Edit) -> Option<Self> {
        Some(match edit {
            Edit::Earlier => Self::Step(-1),
            Edit::Later => Self::Step(1),
            Edit::First => Self::Index(0),
            Edit::Last => Self::Index(usize::MAX),
            _ => return None,
        })
    }

    /// The index a row at `current` in a list of `len` rows moves to, which
    /// never passes either end.
    pub fn resolve(self, current: usize, len: usize) -> usize {
        let last = len.saturating_sub(1);
        match self {
            Self::Index(index) => index,
            Self::Step(step) => current.saturating_add_signed(step),
        }
        .min(last)
    }
}

/// Moves an item to an index among present entries, retaining absent keys.
pub fn move_to_present<T: PartialEq<Q>, Q: ?Sized>(
    items: &mut Vec<T>,
    key: &Q,
    index: usize,
    present: impl Fn(&T) -> bool,
) -> bool {
    let Some(from) = items.iter().position(|item| item == key) else {
        return false;
    };
    let moved = items.remove(from);
    let anchor = items
        .iter()
        .enumerate()
        .filter(|(_, item)| present(item))
        .nth(index)
        .map_or(items.len(), |(at, _)| at);
    items.insert(anchor, moved);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_is_a_move_only_when_it_is_earlier_later_first_or_last() {
        assert_eq!(MoveTarget::of(Edit::Earlier), Some(MoveTarget::Step(-1)));
        assert_eq!(MoveTarget::of(Edit::Later), Some(MoveTarget::Step(1)));
        assert_eq!(MoveTarget::of(Edit::First), Some(MoveTarget::Index(0)));
        assert_eq!(
            MoveTarget::of(Edit::Last),
            Some(MoveTarget::Index(usize::MAX))
        );
        for edit in [
            Edit::Visibility,
            Edit::ResetName,
            Edit::ResetOrder,
            Edit::HideSelected,
            Edit::ShowSelected,
            Edit::HideAll,
            Edit::ShowAll,
        ] {
            assert_eq!(MoveTarget::of(edit), None, "{edit:?}");
        }
    }

    #[test]
    fn a_move_resolves_inside_the_list_and_stops_at_each_end() {
        // (edit, current, len, index)
        for (edit, current, len, index) in [
            (Edit::Earlier, 2, 4, 1),
            (Edit::Earlier, 0, 4, 0),
            (Edit::Later, 1, 4, 2),
            (Edit::Later, 3, 4, 3),
            (Edit::First, 2, 4, 0),
            (Edit::First, 0, 4, 0),
            (Edit::Last, 1, 4, 3),
            (Edit::Last, 3, 4, 3),
            // One row, and none: nowhere to go.
            (Edit::Later, 0, 1, 0),
            (Edit::Last, 0, 1, 0),
            (Edit::Last, 0, 0, 0),
        ] {
            let target = MoveTarget::of(edit).unwrap();
            assert_eq!(
                target.resolve(current, len),
                index,
                "{edit:?} at {current} of {len}"
            );
        }
        // An explicit index past the end lands on the last row.
        assert_eq!(MoveTarget::Index(9).resolve(0, 4), 3);
    }
}
