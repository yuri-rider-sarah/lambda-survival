//! Connections as the game sees them: send messages, poll for the ones received. Messages arrive
//! exactly once, in order. Whatever the transport (QUIC, or in-memory for tests), they are
//! serialised the same way.
//!
//! A link can delay what it sends and what it receives, each by a [`Latency`] that may change
//! over time, to try out the game at high or changing latency (`--simulate-latency`) and to
//! test prediction. Messages stay in order whatever the delay does (as on a reliable stream,
//! where a message can't overtake an earlier one): when the delay falls, they bunch up.

use crate::latency::Latency;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError, unbounded};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The transport's end of a link.
pub(crate) struct Wire {
    /// Hands a serialised control message to the transport. `false` if the connection is gone.
    pub send: Box<dyn Fn(Vec<u8>) -> bool + Send>,
    pub receive: Receiver<Vec<u8>>,
    /// Hands a serialised bulk payload (e.g. a chunk column) to the lower-priority bulk stream.
    pub send_bulk: Box<dyn Fn(Vec<u8>) -> bool + Send>,
    pub receive_bulk: Receiver<Vec<u8>>,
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
    /// Control messages waiting for the delay to pass before being sent.
    outbox: VecDeque<(Instant, Vec<u8>)>,
    /// Bulk payloads waiting for the delay to pass before being sent.
    bulk_outbox: VecDeque<(Instant, Vec<u8>)>,
    /// Control messages received, waiting for the delay to pass.
    inbox: VecDeque<(Instant, Vec<u8>)>,
    /// Bulk payloads received, waiting for the delay to pass.
    bulk_inbox: VecDeque<(Instant, Vec<u8>)>,
    closed: bool,
    _messages: PhantomData<fn(S) -> R>,
}

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("the connection is closed")]
    Closed,
    #[error("malformed message: {0}")]
    Malformed(#[from] postcard::Error),
    #[error("malformed message: {0} trailing bytes")]
    TrailingBytes(usize),
}

fn decode_exact<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, LinkError> {
    let (value, rest) = postcard::take_from_bytes(bytes)?;
    if !rest.is_empty() {
        return Err(LinkError::TrailingBytes(rest.len()));
    }
    Ok(value)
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
            bulk_outbox: VecDeque::new(),
            inbox: VecDeque::new(),
            bulk_inbox: VecDeque::new(),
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

    /// Sends a control message (after the delay, if any).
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

    /// Sends a bulk payload on the lower-priority bulk stream (after the delay, if any).
    pub fn send_bulk<B: Serialize>(&mut self, payload: &B) {
        let bytes = postcard::to_allocvec(payload).expect("bulk payloads serialise");
        if self.sent_delay.is_zero() {
            self.closed |= !(self.wire.send_bulk)(bytes);
        } else {
            let now = Instant::now();
            let due = due_in_order(&self.bulk_outbox, now + self.sent_delay.at(now - self.started));
            self.bulk_outbox.push_back((due, bytes));
        }
    }

    /// Flushes any delayed outgoing control and bulk messages that are due.
    fn flush_outboxes(&mut self, now: Instant) {
        while self.outbox.front().is_some_and(|(due, _)| *due <= now) {
            let (_, bytes) = self.outbox.pop_front().expect("checked");
            self.closed |= !(self.wire.send)(bytes);
        }
        while self.bulk_outbox.front().is_some_and(|(due, _)| *due <= now) {
            let (_, bytes) = self.bulk_outbox.pop_front().expect("checked");
            self.closed |= !(self.wire.send_bulk)(bytes);
        }
    }

    /// The next control message received, if any (once the delay has passed). Also sends delayed
    /// messages that are due.
    pub fn poll(&mut self) -> Result<Option<R>, LinkError> {
        if self.sent_delay.is_zero() && self.received_delay.is_zero() {
            return match self.wire.receive.try_recv() {
                Ok(bytes) => Ok(Some(decode_exact(&bytes)?)),
                Err(TryRecvError::Empty) if self.closed => Err(LinkError::Closed),
                Err(TryRecvError::Empty) => Ok(None),
                Err(TryRecvError::Disconnected) => {
                    self.closed = true;
                    Err(LinkError::Closed)
                }
            };
        }
        let now = Instant::now();
        self.log_latency(now);
        self.flush_outboxes(now);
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
                Ok(Some(decode_exact(&bytes)?))
            }
            Some(_) => Ok(None),
            None if self.closed => Err(LinkError::Closed),
            None => Ok(None),
        }
    }

    /// Waits up to `timeout` for the next control message (avoids busy-sleeping during handshake).
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<R>, LinkError> {
        if self.sent_delay.is_zero() && self.received_delay.is_zero() {
            return match self.wire.receive.recv_timeout(timeout) {
                Ok(bytes) => Ok(Some(decode_exact(&bytes)?)),
                Err(RecvTimeoutError::Timeout) => Ok(None),
                Err(RecvTimeoutError::Disconnected) => {
                    self.closed = true;
                    Err(LinkError::Closed)
                }
            };
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(msg) = self.poll()? {
                return Ok(Some(msg));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let next_due =
                self.outbox.front().map(|(t, _)| *t).into_iter().chain(self.inbox.front().map(|(t, _)| *t)).min();
            let wait = match next_due {
                Some(t) => t.saturating_duration_since(now).min(deadline - now),
                None => (deadline - now).min(Duration::from_millis(5)),
            };
            match self.wire.receive.recv_timeout(wait) {
                Ok(bytes) => {
                    let at = Instant::now();
                    let due = due_in_order(&self.inbox, at + self.received_delay.at(at - self.started));
                    self.inbox.push_back((due, bytes));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.closed = true,
            }
        }
    }

    /// The next bulk payload received, if any (once the delay has passed).
    pub fn poll_bulk<B: DeserializeOwned>(&mut self) -> Result<Option<B>, LinkError> {
        if self.sent_delay.is_zero() && self.received_delay.is_zero() {
            return match self.wire.receive_bulk.try_recv() {
                Ok(bytes) => Ok(Some(decode_exact(&bytes)?)),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => Ok(None),
            };
        }
        let now = Instant::now();
        self.flush_outboxes(now);
        while let Ok(bytes) = self.wire.receive_bulk.try_recv() {
            let due = due_in_order(&self.bulk_inbox, now + self.received_delay.at(now - self.started));
            self.bulk_inbox.push_back((due, bytes));
        }
        match self.bulk_inbox.front() {
            Some((due, _)) if *due <= now => {
                let (_, bytes) = self.bulk_inbox.pop_front().expect("checked");
                Ok(Some(decode_exact(&bytes)?))
            }
            _ => Ok(None),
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
        let outbox_bytes: usize = self.outbox.iter().chain(&self.bulk_outbox).map(|(_, b)| b.len()).sum();
        self.wire.backlog.load(Ordering::Relaxed) + outbox_bytes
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
    let (a_bulk_tx, a_bulk_rx) = unbounded();
    let (b_bulk_tx, b_bulk_rx) = unbounded();
    (Link::new(memory_wire(a_tx, b_rx, a_bulk_tx, b_bulk_rx)), Link::new(memory_wire(b_tx, a_rx, b_bulk_tx, a_bulk_rx)))
}

fn memory_wire(
    to_peer: Sender<Vec<u8>>,
    from_peer: Receiver<Vec<u8>>,
    to_peer_bulk: Sender<Vec<u8>>,
    from_peer_bulk: Receiver<Vec<u8>>,
) -> Wire {
    Wire {
        send: Box::new(move |bytes| to_peer.send(bytes).is_ok()),
        receive: from_peer,
        send_bulk: Box::new(move |bytes| to_peer_bulk.send(bytes).is_ok()),
        receive_bulk: from_peer_bulk,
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
