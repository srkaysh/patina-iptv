//! One local player's viewer choices. Admission can be waiting while a
//! different native session is still on screen.

use crate::playback_health::Phase;

/// When an admitted live channel earns an entry in the viewing history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveHistoryTiming {
    OnStart,
    OnFirstReady,
}

/// How a fresh transport session continues the same channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopen {
    Reauthorize,
    Retry,
}

/// A choice completes at most once. Transport retries are not new choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome<I> {
    Started(I),
    Reused(I),
    Ended(I),
    /// A manual retry played the channel without reviving the failed choice.
    Recovered,
}

/// The caller applies the effects after releasing the selection's borrow.
/// Taking ownership of the payload prevents duplicate writes on reentry.
#[derive(Debug, PartialEq, Eq)]
pub struct Decision<I, H> {
    pub outcome: Option<Outcome<I>>,
    pub history: Option<H>,
}

impl<I, H> Decision<I, H> {
    fn none() -> Self {
        Self {
            outcome: None,
            history: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start<I> {
    Waiting(I),
    Played,
    Failed,
    // A manual retry can earn history without reviving the original choice.
    RetryingChannel,
    Superseded,
}

struct Bound<I, H> {
    session: u64,
    start: Start<I>,
    provisional: Option<H>,
}

/// `I` is the caller's window-local identity. `H` is the exact live history
/// entry captured at admission, including the original browse context.
pub struct Selection<I, H> {
    waiting: Option<I>,
    bound: Option<Bound<I, H>>,
}

impl<I, H> Default for Selection<I, H> {
    fn default() -> Self {
        Self {
            waiting: None,
            bound: None,
        }
    }
}

impl<I: Copy + Eq, H> Selection<I, H> {
    /// New intent wins before a switch delay, a PIN or an asynchronous lookup.
    pub fn request(&mut self, id: I) -> Option<Outcome<I>> {
        let ended = self.supersede();
        self.waiting = Some(id);
        ended
    }

    pub fn waiting(&self) -> Option<I> {
        self.waiting
    }

    pub fn starting(&self) -> Option<I> {
        match self.bound.as_ref()?.start {
            Start::Waiting(id) => Some(id),
            _ => None,
        }
    }

    /// Previous still targets the last committed channel after a failed or
    /// superseded start. A subsequent refusal cannot turn that start into a win.
    pub fn provisional(&self) -> Option<&H> {
        self.bound.as_ref()?.provisional.as_ref()
    }

    /// A replacement was requested before this session ever won. Back
    /// during the next switch must not restore this abandoned transport.
    pub fn abandoned(&self, session: u64) -> bool {
        self.superseded() == Some(session)
    }

    /// The session of the start a replacement abandoned, if one is bound.
    pub fn superseded(&self) -> Option<u64> {
        let bound = self.bound.as_ref()?;
        (bound.start == Start::Superseded).then_some(bound.session)
    }

    pub fn supersede(&mut self) -> Option<Outcome<I>> {
        let ended = self.waiting.take().or_else(|| self.starting());
        if let Some(bound) = &mut self.bound
            && bound.start != Start::Played
        {
            bound.start = Start::Superseded;
        }
        ended.map(Outcome::Ended)
    }

    pub fn cancel(&mut self, id: I) -> Option<Outcome<I>> {
        if self.waiting == Some(id) || self.starting() == Some(id) {
            self.supersede()
        } else {
            None
        }
    }

    pub fn stop(&mut self) -> Option<Outcome<I>> {
        let ended = self.supersede();
        self.bound = None;
        ended
    }

    /// A separately authorized, already playing session needs no new open.
    pub fn reuse(&mut self, id: I, session: u64) -> Decision<I, H> {
        if self.waiting != Some(id) {
            return Decision::none();
        }
        self.waiting = None;
        // The old session may have reached Ready while the same feed was
        // being revalidated. Only its successful reuse can now earn history.
        let history = self
            .bound
            .as_mut()
            .filter(|bound| bound.session == session)
            .and_then(|bound| {
                bound.start = Start::Played;
                bound.provisional.take()
            });
        Decision {
            outcome: Some(Outcome::Reused(id)),
            history,
        }
    }

    /// Bind only the admitted request. Replays carry no live history entry.
    pub fn bind(
        &mut self,
        id: I,
        session: u64,
        timing: LiveHistoryTiming,
        history: Option<H>,
    ) -> Decision<I, H> {
        if self.waiting != Some(id) {
            return Decision::none();
        }
        self.waiting = None;
        let (history, provisional) = match timing {
            LiveHistoryTiming::OnStart => (history, None),
            LiveHistoryTiming::OnFirstReady => (None, history),
        };
        self.bound = Some(Bound {
            session,
            start: Start::Waiting(id),
            provisional,
        });
        Decision {
            outcome: None,
            history,
        }
    }

    /// Only an explicit continuation may move to a new session. Automatic
    /// recovery within the same session needs no action here.
    pub fn rebind(&mut self, previous: u64, next: u64, kind: Reopen) {
        if let Some(bound) = &mut self.bound
            && bound.session == previous
            && previous != next
        {
            bound.session = next;
            // A refused switch can leave a superseded channel on screen.
            // Only Try again can recover it, once no replacement is pending.
            if kind == Reopen::Retry
                && self.waiting.is_none()
                && matches!(bound.start, Start::Failed | Start::Superseded)
            {
                bound.start = Start::RetryingChannel;
            }
        }
    }

    /// Observe the accepted health phase, including failures before native
    /// publication. A visible retry card alone does not end a choice.
    pub fn observe(&mut self, session: u64, phase: &Phase) -> Decision<I, H> {
        let Some(bound) = self.bound.as_mut().filter(|bound| bound.session == session) else {
            return Decision::none();
        };
        let id = match bound.start {
            Start::Waiting(id) => Some(id),
            Start::RetryingChannel => None,
            _ => return Decision::none(),
        };
        match phase {
            Phase::Playing => {
                bound.start = Start::Played;
                Decision {
                    outcome: Some(id.map_or(Outcome::Recovered, Outcome::Started)),
                    history: bound.provisional.take(),
                }
            }
            Phase::Failed(_) | Phase::Idle => {
                bound.start = Start::Failed;
                Decision {
                    outcome: id.map(Outcome::Ended),
                    history: None,
                }
            }
            _ => Decision::none(),
        }
    }
}

#[cfg(test)]
mod tests;
