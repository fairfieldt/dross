//! Preserve a genuine current-document IME control across post-spin bookkeeping.
pub struct Owner<D, I> {
    shown: Option<(Option<D>, I)>,
}

impl<D, I> Default for Owner<D, I> {
    fn default() -> Self {
        Self { shown: None }
    }
}

impl<D: Copy + Eq, I: PartialEq> Owner<D, I> {
    pub fn show(&mut self, document: Option<D>, id: I) {
        self.shown = Some((document, id));
    }

    pub fn hide(&mut self, id: &I) -> bool {
        if self
            .shown
            .as_ref()
            .is_some_and(|(_, current)| current == id)
        {
            self.shown = None;
            true
        } else {
            false
        }
    }

    pub fn document_changed(&mut self, document: Option<D>) -> bool {
        if self
            .shown
            .as_ref()
            .is_some_and(|(owner, _)| *owner != document)
        {
            self.shown = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_identity_requires_only_partial_eq_like_the_pinned_api() {
        #[derive(PartialEq)]
        struct Control(u8);

        let mut state = Owner::default();
        state.show(Some(10), Control(1));
        assert!(state.hide(&Control(1)));
        state.show(Some(20), Control(2));
        assert!(!state.document_changed(Some(20)));
        assert!(!state.hide(&Control(1)));
        assert!(state.hide(&Control(2)));
        state.show(Some(20), Control(3));
        assert!(state.document_changed(None));
    }

    #[test]
    fn old_hide_new_show_then_post_spin_commit_preserves_the_new_control() {
        let mut state = Owner::default();
        state.show(Some(10), 1);
        assert!(state.hide(&1));
        state.show(Some(20), 2);
        assert!(!state.document_changed(Some(20)));
        assert!(!state.hide(&1));
        assert!(state.hide(&2));
    }

    #[test]
    fn stale_statement_is_cleared_even_without_a_matching_old_hide() {
        let mut state = Owner::default();
        state.show(Some(10), 1);
        assert!(state.document_changed(Some(20)));
        assert!(!state.hide(&1));
        state.show(Some(20), 2);
        assert!(!state.hide(&1));
        assert!(state.hide(&2));
    }

    #[test]
    fn same_document_history_keeps_control_but_new_document_or_absence_clears_it() {
        let mut state = Owner::default();
        state.show(Some(10), 1);
        assert!(!state.document_changed(Some(10)));
        assert!(state.document_changed(Some(20)));
        state.show(Some(20), 2);
        assert!(state.document_changed(None));
    }
}
