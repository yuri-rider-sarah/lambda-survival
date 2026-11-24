//! Connections as the game sees them: send messages, poll for the ones received. Messages arrive
//! exactly once, in order. Whatever the transport (QUIC, or in-memory for tests), they are
//! serialised the same way.
//!
//! A link can delay what it sends and what it receives, each by a [`Latency`] that may change
//! over time, to try out the game at high or changing latency (`--simulate-latency`) and to
//! test prediction. Messages stay in order whatever the delay does (as on a reliable stream,
//! where a message can't overtake an earlier one): when the delay falls, they bunch up.

use crate::latency::Latency;
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The transport's end of a link.
pub(crate) struct Wire {
    /// Hands a serialised message to the transport. `false` if the connection is gone.
    pub send: Box<dyn Fn(Vec<u8>) -> bool + Send>,
    pub receive: Receiver<Vec<u8>>,
    /// Bytes handed to the transport and not yet sent.
    pub backlog: Arc<AtomicUsize>,
}

pub struct Link<S, R> {
    wire: Wire,
    /// Delay of what is sent, and of what is received, as of `started`.
    sent_delay: Latency,
    received_delay: Latency,
    started: Instant,
    /// The segment of the delays' profiles last logged.
    logged_segment: Option<(u64, u64)>,
    /// Messages waiting for the delay to pass before being sent.
    outbox: VecDeque<(Instant, Vec<u8>)>,
    /// Messages received, waiting for the delay to pass.
    inbox: VecDeque<(Instant, Vec<u8>)>,
    closed: bool,
    _messages: PhantomData<fn(S) -> R>,
}

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("the connection is closed")]
    Closed,
    #[error("malformed message: {0}")]
    Malformed(#[from] postcard::Error),
}

impl<S: Serialize, R: DeserializeOwned> Link<S, R> {
    pub(crate) fn new(wire: Wire) -> Self {
        Self {
            wire,
            sent_delay: Latency::constant(Duration::ZERO),
            received_delay: Latency::constant(Duration::ZERO),
            started: Instant::now(),
            logged_segment: None,
            outbox: VecDeque::new(),
            inbox: VecDeque::new(),
            closed: false,
            _messages: PhantomData,
        }
    }

    /// Delays everything sent and received by `delay` (adding twice that to the round trip).
    pub fn with_delay(self, delay: Duration) -> Self {
        self.with_latency(Latency::constant(delay), Latency::constant(delay))
    }

    /// Delays what is sent by `sent` and what is received by `received`, timed from now.
    pub fn with_latency(mut self, sent: Latency, received: Latency) -> Self {
        self.sent_delay = sent;
        self.received_delay = received;
        self.started = Instant::now();
        self
    }

    /// Sends a message (after the delay, if any).
    pub fn send(&mut self, message: &S) {
        let bytes = postcard::to_allocvec(message).expect("messages serialise");
        if self.sent_delay.is_zero() {
            self.closed |= !(self.wire.send)(bytes);
        } else {
            let now = Instant::now();
            let due = due_in_order(&self.outbox, now + self.sent_delay.at(now - self.started));
            self.outbox.push_back((due, bytes));
        }
    }

    /// The next message received, if any (once the delay has passed). Also sends delayed
    /// messages that are due.
    pub fn poll(&mut self) -> Result<Option<R>, LinkError> {
        let now = Instant::now();
        self.log_latency(now);
        while self.outbox.front().is_some_and(|(due, _)| *due <= now) {
            let (_, bytes) = self.outbox.pop_front().expect("checked");
            self.closed |= !(self.wire.send)(bytes);
        }
        loop {
            match self.wire.receive.try_recv() {
                Ok(bytes) => {
                    let due = due_in_order(&self.inbox, now + self.received_delay.at(now - self.started));
                    self.inbox.push_back((due, bytes));
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.closed = true;
                    break;
                }
            }
        }
        match self.inbox.front() {
            Some((due, _)) if *due <= now => {
                let (_, bytes) = self.inbox.pop_front().expect("checked");
                Ok(Some(postcard::from_bytes(&bytes)?))
            }
            Some(_) => Ok(None),
            None if self.closed => Err(LinkError::Closed),
            None => Ok(None),
        }
    }

    /// Logs the simulated delays when they start a new segment of their profiles.
    fn log_latency(&mut self, now: Instant) {
        let elapsed = now - self.started;
        let (sent, received) = (&self.sent_delay, &self.received_delay);
        if sent.is_constant() && received.is_constant() {
            return;
        }
        let segment = (sent.segment(elapsed), received.segment(elapsed));
        if self.logged_segment != Some(segment) {
            self.logged_segment = Some(segment);
            log::info!(
                "simulated latency: {} sending, {} receiving",
                sent.describe_at(elapsed),
                received.describe_at(elapsed)
            );
        }
    }

    /// Bytes sent but not yet on their way: a sender should hold back bulk data while this is
    /// large.
    pub fn backlog(&self) -> usize {
        self.wire.backlog.load(Ordering::Relaxed) + self.outbox.iter().map(|(_, b)| b.len()).sum::<usize>()
    }
}

/// When a message delayed until `due` is let through: not before the last one queued.
fn due_in_order(queue: &VecDeque<(Instant, Vec<u8>)>, due: Instant) -> Instant {
    queue.back().map_or(due, |&(last, _)| due.max(last))
}

/// Two links connected to each other in memory.
pub fn memory_pair<A: Serialize + DeserializeOwned, B: Serialize + DeserializeOwned>() -> (Link<A, B>, Link<B, A>) {
    let (a_tx, a_rx) = unbounded();
    let (b_tx, b_rx) = unbounded();
    (Link::new(memory_wire(a_tx, b_rx)), Link::new(memory_wire(b_tx, a_rx)))
}

fn memory_wire(to_peer: Sender<Vec<u8>>, from_peer: Receiver<Vec<u8>>) -> Wire {
    Wire {
        send: Box::new(move |bytes| to_peer.send(bytes).is_ok()),
        receive: from_peer,
        backlog: Arc::new(AtomicUsize::new(0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_arrive_after_the_delay_and_closing_is_noticed() {
        let (a, mut b) = memory_pair::<String, String>();
        let mut a = a.with_delay(Duration::from_millis(30));
        a.send(&"hello".to_owned());
        assert_eq!(b.poll().unwrap(), None, "not sent yet");
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(a.poll().unwrap(), None);
        assert_eq!(b.poll().unwrap().as_deref(), Some("hello"));
        b.send(&"back".to_owned());
        assert_eq!(a.poll().unwrap(), None, "received, but delayed");
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(a.poll().unwrap().as_deref(), Some("back"));
        drop(b);
        assert!(matches!(a.poll(), Err(LinkError::Closed)));
    }

    #[test]
    fn a_falling_delay_keeps_messages_in_order() {
        let (a, mut b) = memory_pair::<u32, u32>();
        // 60 ms for the first 30 ms, then none.
        let mut a = a.with_latency("60,0@0.03".parse().unwrap(), Latency::constant(Duration::ZERO));
        a.send(&1);
        std::thread::sleep(Duration::from_millis(40));
        a.send(&2);
        a.poll().unwrap();
        assert_eq!(b.poll().unwrap(), None, "2 waits behind 1");
        std::thread::sleep(Duration::from_millis(30));
        a.poll().unwrap();
        assert_eq!(b.poll().unwrap(), Some(1));
        assert_eq!(b.poll().unwrap(), Some(2));
    }
}
