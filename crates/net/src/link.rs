//! Connections as the game sees them: send messages, poll for the ones received. Whatever the
//! transport (QUIC, or in-memory for tests), messages are serialised the same way.
//!
//! A link can delay everything it sends and receives by a fixed time, to try out the game at
//! high latency (`--simulate-latency`) and to test prediction.

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How a message must arrive.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Exactly once, in order with the other reliable messages.
    Reliable,
    /// At most once, in any order (for state where only the latest matters).
    Unreliable,
}

/// The transport's end of a link.
pub(crate) struct Wire {
    /// Hands a serialised message to the transport. `false` if the connection is gone.
    pub send: Box<dyn Fn(Delivery, Vec<u8>) -> bool + Send>,
    pub receive: Receiver<Vec<u8>>,
    /// Bytes handed to the transport and not yet sent.
    pub backlog: Arc<AtomicUsize>,
}

pub struct Link<S, R> {
    wire: Wire,
    delay: Duration,
    /// Messages waiting for the delay to pass before being sent.
    outbox: VecDeque<(Instant, Delivery, Vec<u8>)>,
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
            delay: Duration::ZERO,
            outbox: VecDeque::new(),
            inbox: VecDeque::new(),
            closed: false,
            _messages: PhantomData,
        }
    }

    /// Delays everything sent and received by `delay` (adding twice that to the round trip).
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Sends a message (after the delay, if any).
    pub fn send(&mut self, delivery: Delivery, message: &S) {
        let bytes = postcard::to_allocvec(message).expect("messages serialise");
        if self.delay.is_zero() {
            self.closed |= !(self.wire.send)(delivery, bytes);
        } else {
            self.outbox.push_back((Instant::now() + self.delay, delivery, bytes));
        }
    }

    /// The next message received, if any (once the delay has passed). Also sends delayed
    /// messages that are due.
    pub fn poll(&mut self) -> Result<Option<R>, LinkError> {
        let now = Instant::now();
        while self.outbox.front().is_some_and(|(due, _, _)| *due <= now) {
            let (_, delivery, bytes) = self.outbox.pop_front().expect("checked");
            self.closed |= !(self.wire.send)(delivery, bytes);
        }
        loop {
            match self.wire.receive.try_recv() {
                Ok(bytes) => self.inbox.push_back((now + self.delay, bytes)),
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

    /// Bytes sent but not yet on their way: a sender should hold back bulk data while this is
    /// large.
    pub fn backlog(&self) -> usize {
        self.wire.backlog.load(Ordering::Relaxed) + self.outbox.iter().map(|(_, _, b)| b.len()).sum::<usize>()
    }
}

/// Two links connected to each other in memory.
pub fn memory_pair<A: Serialize + DeserializeOwned, B: Serialize + DeserializeOwned>() -> (Link<A, B>, Link<B, A>) {
    let (a_tx, a_rx) = unbounded();
    let (b_tx, b_rx) = unbounded();
    (Link::new(memory_wire(a_tx, b_rx)), Link::new(memory_wire(b_tx, a_rx)))
}

fn memory_wire(to_peer: Sender<Vec<u8>>, from_peer: Receiver<Vec<u8>>) -> Wire {
    Wire {
        send: Box::new(move |_, bytes| to_peer.send(bytes).is_ok()),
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
        a.send(Delivery::Reliable, &"hello".to_owned());
        assert_eq!(b.poll().unwrap(), None, "not sent yet");
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(a.poll().unwrap(), None);
        assert_eq!(b.poll().unwrap().as_deref(), Some("hello"));
        b.send(Delivery::Reliable, &"back".to_owned());
        assert_eq!(a.poll().unwrap(), None, "received, but delayed");
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(a.poll().unwrap().as_deref(), Some("back"));
        drop(b);
        assert!(matches!(a.poll(), Err(LinkError::Closed)));
    }
}
