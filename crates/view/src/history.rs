//! The history window without its looks: search, selection and deleting.
//! It never waits. The window sends the requests and reports the answers.

use copyferry_core::Result;
use copyferry_core::history::Entry;
use copyferry_core::protocol::{Reply, Request};

/// More than the settings allow to keep, apart from pinned entries.
const LIMIT: usize = 100_000;

#[derive(Default)]
pub struct History {
    query: String,
    entries: Vec<Entry>,
    selection: Option<i64>,
    /// The entry whose delete button was clicked once.
    confirming: Option<i64>,
    /// Why the history can't be shown.
    problem: Option<String>,
    loaded: bool,
    /// Counts requests, so that a late answer to an older one can be dropped.
    generation: u64,
    wants_first: bool,
    waiting: bool,
    /// Return was pressed before the answer for the last keys arrived.
    awaited: bool,
}

impl History {
    /// The whole history with the first entry selected.
    pub fn open() -> Self {
        Self {
            wants_first: true,
            waiting: true,
            ..Self::default()
        }
    }

    /// As if just opened. Answers to earlier requests stay out of date.
    pub fn reopen(&mut self) {
        *self = Self {
            generation: self.generation,
            ..Self::open()
        };
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn selection(&self) -> Option<i64> {
        self.selection
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.entries.iter().find(|e| Some(e.id) == self.selection)
    }

    pub fn confirming(&self) -> Option<i64> {
        self.confirming
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// False until the first answer, when an empty list means nothing yet.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Returns whether it differs. Send a new `request` then.
    pub fn set_query(&mut self, query: &str) -> bool {
        if self.query == query {
            return false;
        }
        self.query = query.to_owned();
        self.wants_first = true;
        self.waiting = true;
        // They typed on, so it was not for what comes now.
        self.awaited = false;
        true
    }

    /// What to ask now, and the number to give back with the answer.
    pub fn request(&mut self) -> (u64, Request) {
        self.generation += 1;
        let limit = LIMIT;
        let request = if self.query.is_empty() {
            Request::List { limit }
        } else {
            let query = self.query.clone();
            Request::Search { query, limit }
        };
        (self.generation, request)
    }

    /// Returns false when the answer is out of date.
    pub fn answer(&mut self, generation: u64, reply: Result<Reply>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.waiting = false;
        self.problem = match reply {
            Ok(Reply::Entries(entries)) => {
                self.show(entries);
                return true;
            }
            Ok(Reply::Error(why)) => Some(why),
            Ok(_) => Some("copyferry 的回复不完整".into()),
            Err(e) => Some(e.to_string()),
        };
        self.entries.clear();
        self.set_selection(None);
        self.wants_first = true;
        true
    }

    fn show(&mut self, new: Vec<Entry>) {
        self.loaded = true;
        self.problem = None;
        let old = std::mem::replace(&mut self.entries, new);
        let exists = |id: i64| self.entries.iter().any(|e| e.id == id);
        let first = self.entries.first().map(|e| e.id);
        let selection = match self.selection {
            _ if self.wants_first => first,
            Some(id) if exists(id) => Some(id),
            gone => {
                // Take the one that followed it, or else the one before.
                let place = old.iter().position(|e| Some(e.id) == gone).unwrap_or(0);
                let (before, after) = old.split_at(place);
                let mut near = after.iter().chain(before.iter().rev()).map(|e| e.id);
                near.find(|id| exists(*id)).or(first)
            }
        };
        self.wants_first = false;
        self.set_selection(selection);
    }

    fn set_selection(&mut self, id: Option<i64>) {
        self.selection = id;
        if self.confirming != id {
            self.confirming = None;
        }
    }

    /// Whether the entries belong to what was typed. Until then, Return must wait.
    pub fn is_current(&self) -> bool {
        !self.waiting
    }

    /// What to copy now. Nothing while the answer is still to come: then
    /// `take_awaited` has it afterwards.
    pub fn press_return(&mut self) -> Option<i64> {
        self.awaited = self.waiting;
        if self.waiting { None } else { self.selection }
    }

    /// What an early Return wanted. Ask after every answer.
    pub fn take_awaited(&mut self) -> Option<i64> {
        std::mem::take(&mut self.awaited)
            .then_some(self.selection)
            .flatten()
    }

    pub fn select(&mut self, id: i64) {
        if self.entries.iter().any(|e| e.id == id) {
            self.set_selection(Some(id));
        }
    }

    pub fn step(&mut self, by: isize) {
        let Some(last) = self.entries.len().checked_sub(1) else {
            return;
        };
        let place = self
            .entries
            .iter()
            .position(|e| Some(e.id) == self.selection);
        let place = place.unwrap_or(0).saturating_add_signed(by).min(last);
        self.set_selection(Some(self.entries[place].id));
    }

    /// Returns whether to delete now. The first click only asks: the button is
    /// close to where a click copies, and there is no undo.
    pub fn click_delete(&mut self, id: i64) -> bool {
        if self.confirming == Some(id) {
            self.confirming = None;
            return true;
        }
        self.select(id);
        self.confirming = Some(id);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wording::tests::entry;

    fn list(ids: &[i64]) -> Result<Reply> {
        Ok(Reply::Entries(ids.iter().map(|i| entry(*i, "x")).collect()))
    }

    fn opened(ids: &[i64]) -> History {
        let mut h = History::open();
        let (generation, _) = h.request();
        assert!(h.answer(generation, list(ids)));
        h
    }

    fn reload(h: &mut History, ids: &[i64]) {
        let (generation, _) = h.request();
        assert!(h.answer(generation, list(ids)));
    }

    #[test]
    fn opens_with_the_first_selected() {
        let mut h = History::open();
        assert!(!h.is_loaded() && !h.is_current());
        let (generation, request) = h.request();
        assert!(matches!(request, Request::List { .. }));
        assert!(h.answer(generation, list(&[3, 2, 1])));
        assert!(h.is_loaded() && h.is_current());
        assert_eq!(h.selection(), Some(3));
        assert_eq!(h.selected().unwrap().id, 3);
    }

    #[test]
    fn an_early_return_copies_what_was_typed_before_it() {
        let mut h = opened(&[3, 2, 1]);
        assert_eq!(h.press_return(), Some(3));
        h.set_query("a");
        let (generation, _) = h.request();
        assert_eq!(h.press_return(), None, "3 may not match");
        assert!(h.answer(generation, list(&[2])));
        assert_eq!(h.take_awaited(), Some(2));
        assert_eq!(h.take_awaited(), None, "only once");
    }

    #[test]
    fn typing_on_takes_an_early_return_back() {
        let mut h = opened(&[3, 2, 1]);
        h.set_query("a");
        h.request();
        assert_eq!(h.press_return(), None);
        h.set_query("ab");
        let (generation, _) = h.request();
        assert!(h.answer(generation, list(&[2])));
        assert_eq!(h.take_awaited(), None);
    }

    #[test]
    fn opening_again_ignores_what_was_asked_before() {
        let mut h = opened(&[3, 2, 1]);
        h.set_query("a");
        let (old, _) = h.request();
        h.press_return();
        h.reopen();
        let (generation, request) = h.request();
        assert!(matches!(request, Request::List { .. }));
        assert!(!h.answer(old, list(&[1])));
        assert!(h.answer(generation, list(&[3, 2, 1])));
        assert_eq!((h.selection(), h.take_awaited()), (Some(3), None));
    }

    #[test]
    fn selection_stops_at_both_ends() {
        let mut h = opened(&[3, 2, 1]);
        h.step(-1);
        assert_eq!(h.selection(), Some(3));
        h.step(1);
        assert_eq!(h.selection(), Some(2));
        h.step(9);
        assert_eq!(h.selection(), Some(1));
        let mut h = opened(&[]);
        h.step(1);
        assert_eq!(h.selection(), None);
    }

    #[test]
    fn searching_selects_the_first_result() {
        let mut h = opened(&[3, 2, 1]);
        h.step(1);
        assert!(h.set_query("a"));
        assert!(!h.set_query("a"), "nothing new to ask");
        assert!(
            !h.is_current(),
            "Return must not copy what was selected before"
        );
        let (generation, request) = h.request();
        assert!(matches!(request, Request::Search { ref query, .. } if query == "a"));
        // The clipboard changes before the answer arrives.
        let (newer, _) = h.request();
        assert!(!h.answer(generation, list(&[2])), "out of date");
        assert!(!h.is_current());
        assert!(h.answer(newer, list(&[1, 2])));
        assert!(h.is_current());
        assert_eq!(h.selection(), Some(1));
    }

    #[test]
    fn a_change_keeps_the_selection_or_takes_the_neighbour() {
        let mut h = opened(&[4, 3, 2, 1]);
        h.select(2);
        reload(&mut h, &[5, 4, 3, 2, 1]);
        assert_eq!(h.selection(), Some(2));
        reload(&mut h, &[5, 4, 3, 1]);
        assert_eq!(h.selection(), Some(1), "the one that followed");
        reload(&mut h, &[5, 4, 3]);
        assert_eq!(h.selection(), Some(3), "or else the one before");
        reload(&mut h, &[]);
        assert_eq!(h.selection(), None);
        reload(&mut h, &[6]);
        assert_eq!(h.selection(), Some(6));
    }

    #[test]
    fn deleting_takes_two_clicks() {
        let mut h = opened(&[3, 2, 1]);
        assert!(!h.click_delete(2));
        assert_eq!((h.selection(), h.confirming()), (Some(2), Some(2)));
        h.step(1);
        assert_eq!(h.confirming(), None, "looking at another entry is a no");
        assert!(!h.click_delete(2));
        assert!(!h.click_delete(3), "nor does another entry count");
        assert!(h.click_delete(3));
        assert_eq!(h.confirming(), None);
    }

    #[test]
    fn a_failure_is_explained_until_the_next_answer() {
        let mut h = opened(&[1]);
        let (generation, _) = h.request();
        assert!(h.answer(generation, Err(copyferry_core::Error::NotRunning)));
        assert!(h.problem().is_some() && h.entries().is_empty());
        let (generation, _) = h.request();
        assert!(h.answer(generation, Ok(Reply::Error("x".into()))));
        assert_eq!(h.problem(), Some("x"));
        reload(&mut h, &[2, 1]);
        assert_eq!((h.problem(), h.selection()), (None, Some(2)));
    }
}
