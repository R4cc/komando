//! Komando patch: what a channel's reader hasn't taken yet, beyond what its queue holds.
//!
//! The session used to wait for room in a channel's queue, and every other channel with it: a
//! forwarded connection whose program stopped reading held up the shell beside it. What doesn't
//! fit is kept here instead, and the channel's window isn't topped up until the reader has caught
//! up, so the server sends at most one window more.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use tokio::sync::Notify;
use tokio::sync::mpsc::{Sender, UnboundedSender};

use super::Msg;
use crate::{ChannelId, ChannelMsg};

/// Data is joined up to this size, so a server sending byte by byte costs no more than one
/// sending whole packets.
const JOINED: usize = 32 * 1024;
/// Messages kept, joined ones counting once. A server only gets there with messages other than
/// data, which no window holds back.
const MESSAGES: usize = 4096;

#[derive(Debug)]
enum Held {
    /// Data, or extended data of this type. Copied, as the packets share large buffers.
    Data(Option<u32>, Vec<u8>),
    Other(ChannelMsg),
}

#[derive(Debug, Default)]
struct State {
    messages: VecDeque<Held>,
    bytes: usize,
    /// The session is done with this: what is left goes to the reader, and no more comes.
    ended: bool,
    /// The reader went away.
    unread: bool,
}

impl State {
    fn add(&mut self, ext: Option<u32>, data: &[u8]) {
        self.bytes += data.len();
        if let Some(Held::Data(last, joined)) = self.messages.back_mut()
            && *last == ext
            && joined.len() + data.len() <= JOINED
        {
            joined.extend_from_slice(data);
        } else {
            self.messages.push_back(Held::Data(ext, data.to_vec()));
        }
    }

    fn take(&mut self) -> Option<ChannelMsg> {
        Some(match self.messages.pop_front()? {
            Held::Data(ext, data) => {
                self.bytes -= data.len();
                let data = Bytes::from(data);
                match ext {
                    None => ChannelMsg::Data { data },
                    Some(ext) => ChannelMsg::ExtendedData { data, ext },
                }
            }
            Held::Other(msg) => msg,
        })
    }
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    /// Something was added, or `ended`.
    added: Notify,
    /// Something was taken, or `unread`.
    taken: Notify,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The session's end. Once it is dropped, what it holds still reaches the reader.
#[derive(Debug)]
pub(super) struct Backlog {
    shared: Arc<Shared>,
    /// About the most data kept: a server that minds the window sends no more.
    limit: usize,
}

impl Drop for Backlog {
    fn drop(&mut self) {
        self.shared.state().ended = true;
        self.shared.added.notify_one();
    }
}

impl Backlog {
    /// A backlog of about `limit` bytes that goes to `reader` as it makes room. `session` gets
    /// `Msg::ChannelCaughtUp` whenever all of it has.
    pub(super) fn start(
        id: ChannelId,
        reader: Sender<ChannelMsg>,
        session: UnboundedSender<Msg>,
        limit: usize,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        drop(russh_util::runtime::spawn(hand_over(
            id,
            shared.clone(),
            reader,
            session,
        )));
        Self { shared, limit }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.shared.state().messages.is_empty()
    }

    /// Add `msg`. Waits for room only if the server ignores the channel's window.
    pub(super) async fn push(&self, msg: ChannelMsg) {
        loop {
            {
                let mut state = self.shared.state();
                if state.unread {
                    return;
                }
                if state.bytes <= self.limit && state.messages.len() < MESSAGES {
                    match msg {
                        ChannelMsg::Data { data } => state.add(None, &data),
                        ChannelMsg::ExtendedData { data, ext } => state.add(Some(ext), &data),
                        msg => state.messages.push_back(Held::Other(msg)),
                    }
                    break;
                }
            }
            self.shared.taken.notified().await;
        }
        self.shared.added.notify_one();
    }
}

async fn hand_over(
    id: ChannelId,
    shared: Arc<Shared>,
    reader: Sender<ChannelMsg>,
    session: UnboundedSender<Msg>,
) {
    loop {
        // Room first, so a message that still waits for it counts as part of the backlog.
        let Ok(room) = reader.reserve().await else {
            {
                let mut state = shared.state();
                state.unread = true;
                state.messages.clear();
            }
            shared.taken.notify_one();
            let _ = session.send(Msg::ChannelCaughtUp { id });
            return;
        };
        let (msg, caught_up) = loop {
            {
                let mut state = shared.state();
                if let Some(msg) = state.take() {
                    break (msg, state.messages.is_empty());
                }
                if state.ended {
                    return;
                }
            }
            shared.added.notified().await;
        };
        room.send(msg);
        shared.taken.notify_one();
        if caught_up {
            let _ = session.send(Msg::ChannelCaughtUp { id });
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::{channel, unbounded_channel};

    use super::*;

    fn data(bytes: &[u8]) -> ChannelMsg {
        ChannelMsg::Data {
            data: Bytes::copy_from_slice(bytes),
        }
    }

    #[tokio::test]
    async fn everything_arrives_in_order_and_small_data_joined() {
        let (reader, mut read) = channel(1);
        let (session, mut told) = unbounded_channel();
        reader.try_send(data(b"queued")).unwrap();
        let backlog = Backlog::start(ChannelId(3), reader, session, 1 << 20);
        for i in 0..10_000u32 {
            backlog.push(data(&i.to_be_bytes())).await;
        }
        backlog
            .push(ChannelMsg::ExtendedData {
                data: Bytes::from_static(b"err"),
                ext: 1,
            })
            .await;
        backlog.push(ChannelMsg::ExitStatus { exit_status: 7 }).await;
        assert!(!backlog.is_empty() && told.try_recv().is_err());
        assert!(backlog.shared.state().messages.len() < 10, "joined");

        // The session ends, as when the server closes the connection: the rest still arrives.
        drop(backlog);
        assert!(matches!(read.recv().await, Some(ChannelMsg::Data { data }) if data == "queued"));
        let mut all = Vec::new();
        let mut after = Vec::new();
        while let Some(msg) = read.recv().await {
            match msg {
                ChannelMsg::Data { data } => all.extend_from_slice(&data),
                other => after.push(other),
            }
        }
        assert_eq!(all.len(), 40_000);
        assert!(all.chunks(4).zip(0u32..).all(|(number, i)| number == i.to_be_bytes()));
        assert!(matches!(
            after[..],
            [
                ChannelMsg::ExtendedData { ext: 1, .. },
                ChannelMsg::ExitStatus { exit_status: 7 }
            ]
        ));
        assert!(matches!(
            told.recv().await,
            Some(Msg::ChannelCaughtUp { id: ChannelId(3) })
        ));
    }

    #[tokio::test]
    async fn only_a_server_that_ignores_the_window_waits_and_not_for_a_reader_that_left() {
        let (reader, read) = channel(1);
        let (session, mut told) = unbounded_channel();
        reader.try_send(data(b"queued")).unwrap();
        let backlog = Backlog::start(ChannelId(0), reader, session, 10);
        backlog.push(data(&[1; 40_000])).await;
        {
            let more = backlog.push(data(b"more"));
            tokio::pin!(more);
            assert!(futures::poll!(&mut more).is_pending(), "over the limit");
            drop(read);
            more.await;
        }
        assert!(matches!(told.recv().await, Some(Msg::ChannelCaughtUp { .. })));
        assert!(backlog.is_empty());
    }
}
