//! The browser's one queue: whoever acts on the page (an agent's navigation, the owner's
//! input) takes its slot for the time of one CDP call, the owner ahead of waiting agents.

use crate::BrowserError;
use smol::channel::{Receiver, Sender};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Default)]
pub struct Queue(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    busy: bool,
    closed: bool,
    owners: VecDeque<Sender<()>>,
    agents: VecDeque<Sender<()>>,
}

impl State {
    /// Hands the slot to the next waiter, the owner first, or frees it.
    fn release(&mut self) {
        while let Some(next) = self.owners.pop_front().or_else(|| self.agents.pop_front()) {
            // Fails only when its waiter is gone: try the next one.
            if next.try_send(()).is_ok() {
                return;
            }
        }
        self.busy = false;
    }
}

/// Holds the queue's slot; the next waiter gets it when this is dropped.
pub struct QueueGuard(Arc<Mutex<State>>);

impl Drop for QueueGuard {
    fn drop(&mut self) {
        lock(&self.0).release();
    }
}

impl Queue {
    /// The slot for an agent's command, after the owner's input and the agents already waiting.
    pub fn agent(&self) -> impl Future<Output = Result<QueueGuard, BrowserError>> + Send + use<> {
        self.take(false)
    }

    /// The slot for the owner's input: next, ahead of every waiting agent.
    pub fn owner(&self) -> impl Future<Output = Result<QueueGuard, BrowserError>> + Send + use<> {
        self.take(true)
    }

    /// Every waiter, and every later caller, answers `Closed` at once.
    pub fn close(&self) {
        let mut state = lock(&self.0);
        state.closed = true;
        state.owners.clear();
        state.agents.clear();
    }

    fn take(
        &self,
        owner: bool,
    ) -> impl Future<Output = Result<QueueGuard, BrowserError>> + Send + use<> {
        let state = self.0.clone();
        async move {
            let granted = {
                let mut locked = lock(&state);
                if locked.closed {
                    return Err(BrowserError::Closed);
                }
                if !locked.busy {
                    locked.busy = true;
                    None
                } else {
                    let (tx, rx) = smol::channel::bounded(1);
                    if owner {
                        locked.owners.push_back(tx);
                    } else {
                        locked.agents.push_back(tx);
                    }
                    Some(rx)
                }
            };
            if let Some(rx) = granted {
                let mut waiting = Waiting {
                    state: state.clone(),
                    rx,
                    granted: false,
                };
                waiting.rx.recv().await.map_err(|_| BrowserError::Closed)?;
                waiting.granted = true;
            }
            Ok(QueueGuard(state))
        }
    }
}

/// A waiter whose future is dropped: leaves the line, or passes on a slot it was just given.
struct Waiting {
    state: Arc<Mutex<State>>,
    rx: Receiver<()>,
    /// The slot came and the guard now holds it.
    granted: bool,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if self.granted {
            return;
        }
        let mut state = lock(&self.state);
        // Grants happen under the lock: holding it, either the slot came or the sender is queued.
        if self.rx.try_recv().is_ok() {
            state.release();
        } else {
            self.rx.close();
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn within<T>(future: impl Future<Output = T>) -> T {
        smol::future::or(future, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            panic!("no answer within 5 s")
        })
        .await
    }

    /// Lets every spawned task run as far as it can.
    async fn settle() {
        smol::Timer::after(Duration::from_millis(50)).await;
    }

    #[test]
    fn the_owner_goes_before_waiting_agents() {
        smol::block_on(within(async {
            let queue = Queue::default();
            let held = queue.agent().await.expect("free slot");
            let order = Arc::new(Mutex::new(Vec::new()));
            let mut waiters = Vec::new();
            for name in ["agent 1", "agent 2", "owner"] {
                let wait = queue.take(name == "owner");
                let order = order.clone();
                waiters.push(smol::spawn(async move {
                    let _guard = wait.await.expect("slot");
                    order.lock().expect("order").push(name);
                    settle().await;
                }));
                settle().await;
            }
            drop(held);
            for waiter in waiters {
                waiter.await;
            }
            assert_eq!(
                *order.lock().expect("order"),
                ["owner", "agent 1", "agent 2"]
            );
        }));
    }

    #[test]
    fn closing_ends_every_waiter_at_once() {
        smol::block_on(within(async {
            let queue = Queue::default();
            let held = queue.owner().await.expect("free slot");
            let agent = smol::spawn(queue.agent());
            let owner = smol::spawn(queue.owner());
            settle().await;
            let started = std::time::Instant::now();
            queue.close();
            assert!(matches!(agent.await, Err(BrowserError::Closed)));
            assert!(matches!(owner.await, Err(BrowserError::Closed)));
            assert!(started.elapsed() < Duration::from_millis(50));
            assert!(matches!(queue.agent().await, Err(BrowserError::Closed)));
            drop(held);
        }));
    }

    /// A waiter that gives up never keeps the slot from the ones behind it.
    #[test]
    fn a_dropped_waiter_passes_the_slot_on() {
        smol::block_on(within(async {
            let queue = Queue::default();
            let held = queue.agent().await.expect("free slot");
            let gone = smol::spawn(queue.owner());
            settle().await;
            let next = smol::spawn(queue.agent());
            settle().await;
            gone.cancel().await;
            drop(held);
            let _guard = next.await.expect("slot");
        }));
    }
}
