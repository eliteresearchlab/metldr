use std::rc::Rc;

/// The confirmed text of the visible draft and its memory-only fence.
pub(super) struct Queued<F> {
    confirmed: Rc<str>,
    pub(super) fence: F,
}

pub(super) fn first_question(text: &str) -> Result<String, ()> {
    let text = text.trim();
    metldr_conversation::valid_question(text).then(|| text.to_owned()).ok_or(())
}

pub(super) fn extend_question(confirmed: &str, suffix: &str) -> Result<Option<String>, ()> {
    let suffix = suffix.trim();
    if suffix.is_empty() {
        return Ok(None);
    }
    if confirmed.len() + 1 + suffix.len() > metldr_conversation::MAX_QUESTION_BYTES {
        return Err(());
    }
    Ok(Some(format!("{confirmed}\n{suffix}")))
}

impl<F> Queued<F> {
    pub(super) fn new(fence: F, confirmed: String) -> Self {
        Self { confirmed: Rc::from(confirmed), fence }
    }

    fn rest<'a>(&self, draft: &'a str) -> Option<&'a str> {
        let rest = draft.strip_prefix(&*self.confirmed)?;
        (rest.is_empty() || rest.starts_with('\n')).then_some(rest)
    }

    pub(super) fn matches(&self, draft: &str) -> bool {
        self.rest(draft).is_some()
    }

    pub(super) fn confirmed(&self) -> &str {
        &self.confirmed
    }

    pub(super) fn submitted(&self, draft: &str) -> Option<String> {
        self.rest(draft).map(|_| self.confirmed.to_string())
    }

    pub(super) fn unsent<'a>(&self, draft: &'a str) -> Option<&'a str> {
        self.rest(draft).map(|rest| rest.strip_prefix('\n').unwrap_or(rest))
    }

    /// The unsent suffix and where the confirmed question plus its boundary ends, when it is nonempty.
    pub(super) fn unsent_part<'a>(&self, draft: &'a str) -> Option<(&'a str, Option<usize>)> {
        let suffix = self.unsent(draft)?;
        Some((suffix, (!suffix.is_empty()).then_some(self.confirmed.len() + 1)))
    }

    pub(super) fn confirm(&mut self, confirmed: String) {
        self.confirmed = Rc::from(confirmed);
    }
}

impl<F: Clone> Clone for Queued<F> {
    fn clone(&self) -> Self {
        Self { confirmed: Rc::clone(&self.confirmed), fence: self.fence.clone() }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn queued_questions_extend_the_confirmed_prefix_and_stay_bounded() {
        let mut queued = super::Queued::new((), super::first_question("one").unwrap());
        assert!(queued.matches("one\nmore"));
        assert!(queued.matches("one"));
        assert!(!queued.matches("ona"));
        assert!(!queued.matches("🦀"));
        assert_eq!(queued.submitted("one\nmore").as_deref(), Some("one"));
        assert_eq!(queued.unsent("one\n  more  "), Some("  more  "));
        assert_eq!(queued.unsent_part("one\n  more  "), Some(("  more  ", Some(4))));
        assert_eq!(queued.unsent_part("one"), Some(("", None)));
        let joined = super::extend_question("one", " two ").unwrap().unwrap();
        assert_eq!(joined, "one\ntwo");
        assert_eq!(super::extend_question("one", "   ").unwrap(), None);
        queued.confirm(joined);
        assert!(queued.matches("one\ntwo\n unsent "));
        assert_eq!(queued.unsent("one\ntwo\n unsent "), Some(" unsent "));
        assert!(!queued.matches("one\nthree"));
        let huge = "x".repeat(metldr_conversation::MAX_QUESTION_BYTES + 1);
        assert!(super::first_question(&huge).is_err());
        assert!(super::extend_question("one", &huge).is_err());
        assert!(super::extend_question(&huge[..metldr_conversation::MAX_QUESTION_BYTES], "x").is_err());
    }
}
