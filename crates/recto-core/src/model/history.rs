use std::collections::VecDeque;

/// Bounded undo/redo history stack holding isolated snapshots.
pub struct StateHistory<T: Clone> {
    entries: VecDeque<T>,
    index: Option<usize>,
    limit: usize,
}

impl<T: Clone> StateHistory<T> {
    pub fn new(limit: usize) -> Self {
        assert!(limit > 0, "History limit must be a positive integer.");
        Self {
            entries: VecDeque::with_capacity(limit),
            index: None,
            limit,
        }
    }

    pub fn push(&mut self, value: T) {
        if let Some(idx) = self.index {
            self.entries.truncate(idx + 1);
        } else {
            self.entries.clear();
        }
        self.entries.push_back(value);
        if self.entries.len() > self.limit {
            self.entries.pop_front();
        }
        self.index = Some(self.entries.len() - 1);
    }

    pub fn current(&self) -> Option<&T> {
        self.index.and_then(|index| self.entries.get(index))
    }

    pub fn can_undo(&self) -> bool {
        self.index.is_some_and(|i| i > 0)
    }

    pub fn can_redo(&self) -> bool {
        self.index.is_some_and(|i| i + 1 < self.entries.len())
    }

    pub fn position(&self) -> Option<usize> {
        self.index
    }

    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator {
        self.entries.iter()
    }

    /// Move directly to a retained state without cloning intermediate
    /// snapshots. Only a subsequent push discards the redo branch.
    pub fn jump_to(&mut self, index: usize) -> Option<T> {
        if self.index == Some(index) {
            return None;
        }
        let target = self.entries.get(index)?.clone();
        self.index = Some(index);
        Some(target)
    }

    pub fn undo(&mut self) -> Option<T> {
        self.jump_to(self.index?.checked_sub(1)?)
    }

    pub fn redo(&mut self) -> Option<T> {
        self.jump_to(self.index? + 1)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index = None;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_history_navigation_keeps_redo_until_a_new_edit() {
        let mut history = StateHistory::new(4);
        assert_eq!(history.jump_to(0), None);
        for i in 0..6 {
            history.push(i);
        }
        assert_eq!(history.entries().copied().collect::<Vec<_>>(), [2, 3, 4, 5]);
        assert_eq!(history.jump_to(0), Some(2));
        assert_eq!(history.jump_to(0), None);
        assert_eq!(history.jump_to(4), None);
        assert_eq!(history.position(), Some(0));
        assert_eq!(history.redo(), Some(3));
        assert_eq!(history.jump_to(3), Some(5));
        assert_eq!(history.jump_to(1), Some(3));
        history.push(7);
        assert!(!history.can_redo());
        assert_eq!(history.entries().copied().collect::<Vec<_>>(), [2, 3, 7]);
    }

    #[test]
    fn history_limits_branching_and_isolation() {
        let mut hist = StateHistory::new(3);
        assert!(!hist.can_undo());
        hist.push(vec![1]);
        hist.push(vec![1, 2]);
        hist.push(vec![1, 2, 3]);
        hist.push(vec![1, 2, 3, 4]);
        assert_eq!(hist.len(), 3);
        assert_eq!(hist.undo(), Some(vec![1, 2, 3]));
        assert_eq!(hist.undo(), Some(vec![1, 2]));
        assert_eq!(hist.undo(), None);
        assert_eq!(hist.redo(), Some(vec![1, 2, 3]));
        // Branching discards previous redo tail
        hist.push(vec![99]);
        assert!(!hist.can_redo());
        assert_eq!(hist.undo(), Some(vec![1, 2, 3]));
        hist.clear();
        assert!(hist.is_empty());
    }
}
