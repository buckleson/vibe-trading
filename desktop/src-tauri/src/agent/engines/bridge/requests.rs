//! Where a request waiting for the trader is decided, once (the web's
//! `approvals.py`).
//!
//! A request ends under this mutex: whoever removes it from the parked map
//! owns the decision. The trader's [`Requests::answer`] removes it and
//! hands the answer to the waiting call; the call's expiry or its turn's end
//! ([`Requests::take`], [`Requests::end_run`]) remove it and the remover
//! refuses. A [`Requests::take`] that finds the request gone loses the
//! race, and the waiter then reads the answer that is already there, so
//! the trader's answer wins a tie.
//!
//! The map is bounded by the bridge (one request waits per turn, two turns
//! at once); the answered list keeps the last [`ANSWERED_KEPT`] ids so a
//! second answer is told it came too late rather than that it was unknown.

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use tokio::sync::oneshot;

/// The most characters of a trader's note kept.
const MAX_NOTE_CHARS: usize = 500;

/// How many answered request ids are remembered.
const ANSWERED_KEPT: usize = 32;

/// Who or what ended a request. Every source but [`Source::User`] refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    User,
    Timeout,
    TurnEnd,
}

impl Source {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Source::User => "user",
            Source::Timeout => "timeout",
            Source::TurnEnd => "turn_end",
        }
    }
}

/// The trader's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) allow: bool,
    pub(crate) note: Option<String>,
}

/// Why an answer was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnswerError {
    /// No such request for this trader and run.
    Unknown,
    /// It ended already: answered, expired or with its turn.
    Answered,
}

struct Parked {
    run_id: String,
    user_id: String,
    tx: oneshot::Sender<Answer>,
}

#[derive(Default)]
struct State {
    parked: HashMap<String, Parked>,
    /// `(request_id, run_id, user_id)`, oldest first.
    answered: VecDeque<(String, String, String)>,
}

impl State {
    fn remember(&mut self, request_id: &str, run_id: &str, user_id: &str) {
        if self.answered.len() >= ANSWERED_KEPT {
            self.answered.pop_front();
        }
        self.answered
            .push_back((request_id.into(), run_id.into(), user_id.into()));
    }

    fn remove(&mut self, request_id: &str) -> Option<Parked> {
        let parked = self.parked.remove(request_id)?;
        self.remember(request_id, &parked.run_id, &parked.user_id);
        Some(parked)
    }
}

/// Every request waiting now, across turns.
#[derive(Default)]
pub(crate) struct Requests {
    state: Mutex<State>,
}

impl Requests {
    pub(crate) fn new() -> Requests {
        Requests::default()
    }

    /// Open a request; the receiver gets the trader's answer if one comes.
    pub(crate) fn park(
        &self,
        run_id: &str,
        user_id: &str,
        request_id: &str,
    ) -> oneshot::Receiver<Answer> {
        let (tx, rx) = oneshot::channel();
        self.state.lock().parked.insert(
            request_id.to_string(),
            Parked {
                run_id: run_id.to_string(),
                user_id: user_id.to_string(),
                tx,
            },
        );
        rx
    }

    /// The trader's answer. The note is cut to 500 characters.
    pub(crate) fn answer(
        &self,
        run_id: &str,
        request_id: &str,
        user_id: &str,
        allow: bool,
        note: Option<&str>,
    ) -> Result<(), AnswerError> {
        let note = note
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(|n| n.chars().take(MAX_NOTE_CHARS).collect::<String>());
        let mut state = self.state.lock();
        match state.parked.get(request_id) {
            Some(p) if p.run_id == run_id && p.user_id == user_id => {}
            Some(_) => return Err(AnswerError::Unknown),
            None => {
                let seen = state
                    .answered
                    .iter()
                    .any(|(id, run, user)| id == request_id && run == run_id && user == user_id);
                return Err(if seen {
                    AnswerError::Answered
                } else {
                    AnswerError::Unknown
                });
            }
        }
        if let Some(parked) = state.remove(request_id) {
            // The send is inside the lock: a waiter whose `take` then fails
            // finds the answer already in its receiver.
            let _ = parked.tx.send(Answer { allow, note });
        }
        Ok(())
    }

    /// End a request without the trader (expiry, turn end). True when this
    /// caller ended it and so refuses; false when it was already decided.
    pub(crate) fn take(&self, request_id: &str) -> bool {
        self.state.lock().remove(request_id).is_some()
    }

    /// End every request of a run still waiting; the ids that were.
    pub(crate) fn end_run(&self, run_id: &str) -> Vec<String> {
        let mut state = self.state.lock();
        let ids: Vec<String> = state
            .parked
            .iter()
            .filter(|(_, p)| p.run_id == run_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            state.remove(id);
        }
        ids
    }

    /// Requests waiting now.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.state.lock().parked.len()
    }
}
