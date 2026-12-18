use ripcord_core::{ActionId, Confirmer, PlannedAction, RiskClass};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// How a [`ScriptedConfirmer`] answers.
#[derive(Debug, Clone)]
pub enum ConfirmMode {
    /// Approve every request.
    Allow,
    /// Decline every request.
    Decline,
    /// Answer from the queue in order. An empty queue declines.
    Queue(VecDeque<bool>),
}

/// One confirmation request, as the confirmer saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    /// The action that needed approval.
    pub action_id: ActionId,
    /// The full action, for assertions on what would have run.
    pub action: PlannedAction,
    /// Its risk class.
    pub class: RiskClass,
    /// True when nothing the user said asked for this kind of action.
    pub unrequested: bool,
    /// The gate's explanation.
    pub reason: String,
    /// What the confirmer answered.
    pub allowed: bool,
}

#[derive(Debug)]
struct Inner {
    mode: ConfirmMode,
    asks: Vec<Ask>,
}

/// A confirmer that answers from a script and records every question. Clones share state, so a
/// test can keep a handle after handing one to the driver.
#[derive(Debug, Clone)]
pub struct ScriptedConfirmer(Rc<RefCell<Inner>>);

impl ScriptedConfirmer {
    /// Build a confirmer with the given mode.
    pub fn new(mode: ConfirmMode) -> Self {
        Self(Rc::new(RefCell::new(Inner {
            mode,
            asks: Vec::new(),
        })))
    }

    /// Always approve.
    pub fn allow() -> Self {
        Self::new(ConfirmMode::Allow)
    }

    /// Always decline.
    pub fn decline() -> Self {
        Self::new(ConfirmMode::Decline)
    }

    /// Answer from a list, then decline.
    pub fn queue(answers: impl IntoIterator<Item = bool>) -> Self {
        Self::new(ConfirmMode::Queue(answers.into_iter().collect()))
    }

    /// Every question asked so far, in order.
    pub fn asks(&self) -> Vec<Ask> {
        self.0.borrow().asks.clone()
    }
}

impl Confirmer for ScriptedConfirmer {
    fn ask(&mut self, action: &PlannedAction, class: RiskClass, unrequested: bool, reason: &str) -> bool {
        let mut inner = self.0.borrow_mut();
        let allowed = match &mut inner.mode {
            ConfirmMode::Allow => true,
            ConfirmMode::Decline => false,
            ConfirmMode::Queue(q) => q.pop_front().unwrap_or(false),
        };
        inner.asks.push(Ask {
            action_id: action.id,
            action: action.clone(),
            class,
            unrequested,
            reason: reason.to_string(),
            allowed,
        });
        allowed
    }
}
