//! A framed request multiplexer on the environment's inherited private socket.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::platform::net::UnixStream;
use tokio::{
    io::BufReader,
    sync::{mpsc, oneshot},
    time::{Duration, Instant},
};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::protocol::{Event, Request};
use crate::{
    error::{Error, Result},
    microvm::wire,
};

pub(super) type StoragePaused<'a> = &'a (dyn Fn() -> bool + Send + Sync);

enum RequestMode<'a> {
    Command,
    Observation,
    InitialTurn(Instant),
    Resume(StoragePaused<'a>),
}

struct Reply {
    sender: oneshot::Sender<Event>,
    closing: bool,
}

#[derive(Default)]
struct Pending {
    replies: Mutex<HashMap<String, Option<Reply>>>,
    invalid_frame: AtomicBool,
    closed: AtomicBool,
}

struct RequestGuard {
    pending: Arc<Pending>,
    id: String,
    fence: Option<CancellationToken>,
    completed: bool,
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.pending.replies.lock().unwrap().remove(&self.id);
        if !self.completed
            && let Some(stop) = &self.fence
        {
            stop.cancel();
        }
    }
}

/// Controller-owned endpoint. A disconnected controller stops its environment;
/// provider detach never drops this channel.
#[derive(Clone)]
pub struct Channel {
    output: mpsc::Sender<Request>,
    pending: Arc<Pending>,
    stop: CancellationToken,
}

impl Channel {
    pub fn attach(stream: UnixStream) -> (Self, mpsc::Receiver<Event>) {
        Self::attach_with_event_stop(stream, None)
    }

    /// The Firecracker bridge owns the event reader through finalization. A
    /// request failure still shuts down writes and fences new requests, but
    /// events already sent by the helper may still describe workload failure.
    pub(crate) fn attach_guest(stream: UnixStream) -> (Self, mpsc::Receiver<Event>, DropGuard) {
        let event_stop = CancellationToken::new();
        let (channel, events) = Self::attach_with_event_stop(stream, Some(event_stop.clone()));
        (channel, events, event_stop.drop_guard())
    }

    /// A failed native request must stop admission immediately. Let the
    /// independent reader finish buffered events, even when the last write
    /// races EOF. A peer keeping the socket open cannot postpone fencing.
    pub(crate) fn attach_native(stream: UnixStream) -> (Self, mpsc::Receiver<Event>, DropGuard) {
        let event_stop = CancellationToken::new();
        let (channel, events) = Self::attach_with_event_stop(stream, Some(event_stop.clone()));
        let requests = channel.stop.clone();
        let guard = event_stop.clone().drop_guard();
        tokio::spawn(async move {
            tokio::select! {
                () = event_stop.cancelled() => {}
                () = async {
                    requests.cancelled().await;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                } => event_stop.cancel(),
            }
        });
        (channel, events, guard)
    }

    fn attach_with_event_stop(
        stream: UnixStream,
        event_stop: Option<CancellationToken>,
    ) -> (Self, mpsc::Receiver<Event>) {
        let (read, mut write) = stream.into_split();
        let (output, mut requests) = mpsc::channel(32);
        let (events, received) = mpsc::channel(32);
        let pending = Arc::new(Pending::default());
        let stop = CancellationToken::new();
        let writing_stop = stop.clone();
        let writing_pending = event_stop.as_ref().map(|_| pending.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = writing_stop.cancelled() => break,
                    request = requests.recv() => {
                        let Some(request) = request else { break; };
                        let result = tokio::select! {
                            () = writing_stop.cancelled() => break,
                            result = wire::write(&mut write, &request) => result,
                        };
                        if result.is_err() { break; }
                    }
                }
            }
            drop(requests);
            writing_stop.cancel();
            if let Some(pending) = writing_pending {
                // Report request disconnection immediately even if the reader
                // still has a backlog of control events to forward.
                pending.replies.lock().unwrap().clear();
            }
        });
        let reading_stop = event_stop.unwrap_or_else(|| stop.clone());
        let request_stop = stop.clone();
        let reading_pending = pending.clone();
        tokio::spawn(async move {
            let mut read = BufReader::new(read);
            let mut close_accepted = false;
            loop {
                let value = tokio::select! {
                    () = reading_stop.cancelled() => break,
                    value = wire::read(&mut read) => value,
                };
                let event = match value {
                    Ok(Some(value)) => serde_json::from_value::<Event>(value).ok(),
                    Ok(None) => {
                        reading_pending
                            .closed
                            .store(close_accepted, Ordering::Release);
                        break;
                    }
                    Err(error) if error.is_unavailable() => break,
                    Err(_) => None,
                };
                let Some(event) = event else {
                    reading_pending.invalid_frame.store(true, Ordering::Release);
                    break;
                };
                let request = match &event {
                    Event::JobStarted { request_id, .. }
                    | Event::JobStatus { request_id, .. }
                    | Event::JobLookup { request_id, .. }
                    | Event::Activity { request_id, .. }
                    | Event::Accepted { request_id }
                    | Event::TurnRefused { request_id, .. }
                    | Event::Refused { request_id, .. } => Some(request_id),
                    _ => None,
                };
                if let Some(request) = request {
                    let reply = reading_pending
                        .replies
                        .lock()
                        .unwrap()
                        .get_mut(request)
                        .and_then(Option::take);
                    if let Some(reply) = reply {
                        // Record the acknowledgement before reading EOF. The
                        // requester may not have had a chance to wake up yet.
                        if reply.closing && matches!(event, Event::Accepted { .. }) {
                            close_accepted = true;
                        }
                        let _ = reply.sender.send(event);
                    }
                    continue;
                }
                let delivered = tokio::select! {
                    () = reading_stop.cancelled() => break,
                    result = events.send(event) => result,
                };
                if delivered.is_err() {
                    break;
                }
            }
            request_stop.cancel();
            reading_pending.replies.lock().unwrap().clear();
        });
        (
            Self {
                output,
                pending,
                stop,
            },
            received,
        )
    }

    pub(crate) fn invalid_frame(&self) -> bool {
        self.pending.invalid_frame.load(Ordering::Acquire)
    }

    pub(crate) fn finish_native(&self) -> Result<()> {
        if self.pending.closed.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(self.disconnect_error())
        }
    }

    pub(crate) fn disconnect_error(&self) -> Error {
        if self.invalid_frame() {
            return super::protocol::invalid_control_frame();
        }
        Error::unavailable("Execution environment disconnected.")
    }

    pub async fn request(&self, request: Request) -> Result<Event> {
        self.dispatch(request, RequestMode::Command).await
    }

    pub(crate) async fn observe(&self, request: Request) -> Result<Event> {
        self.dispatch(request, RequestMode::Observation).await
    }

    pub(super) async fn resume_with_storage_pause(
        &self,
        request: Request,
        storage_paused: StoragePaused<'_>,
    ) -> Result<Event> {
        self.dispatch(request, RequestMode::Resume(storage_paused))
            .await
    }

    pub(super) async fn initial_turn(&self, request: Request, deadline: Instant) -> Result<Event> {
        self.dispatch(request, RequestMode::InitialTurn(deadline))
            .await
    }

    async fn dispatch(&self, request: Request, mode: RequestMode<'_>) -> Result<Event> {
        let fence_on_timeout = !matches!(mode, RequestMode::Observation);
        let id = match &request {
            Request::StartJob { request_id, .. }
            | Request::JobStatus { request_id, .. }
            | Request::LookupJob { request_id, .. }
            | Request::ResumeTurn { request_id, .. }
            | Request::PauseTurn { request_id, .. }
            | Request::CancelTurn { request_id, .. }
            | Request::Close { request_id }
            | Request::Activity { request_id } => request_id.clone(),
        };
        let (sender, receiver) = oneshot::channel();
        {
            let mut replies = self.pending.replies.lock().unwrap();
            if self.stop.is_cancelled() {
                return Err(self.disconnect_error());
            }
            if replies.len() >= 32 {
                return Err(Error::too_many_requests(
                    "Execution environment control is busy.",
                ));
            }
            if replies.contains_key(&id) {
                return Err(Error::conflict(
                    "This control request is already in flight.",
                ));
            }
            let closing = matches!(request, Request::Close { .. });
            replies.insert(id.clone(), Some(Reply { sender, closing }));
        }
        let mut guard = RequestGuard {
            pending: self.pending.clone(),
            id: id.clone(),
            fence: fence_on_timeout.then(|| self.stop.clone()),
            completed: false,
        };
        let dispatch = async {
            self.output
                .send(request)
                .await
                .map_err(|_| self.disconnect_error())?;
            receiver.await.map_err(|_| self.disconnect_error())
        };
        let observed = match mode {
            RequestMode::Resume(paused) => observe_resume(dispatch, paused).await,
            RequestMode::InitialTurn(deadline) => {
                tokio::time::timeout_at(deadline, dispatch).await.ok()
            }
            RequestMode::Command | RequestMode::Observation => {
                tokio::time::timeout(Duration::from_secs(10), dispatch)
                    .await
                    .ok()
            }
        };
        let result = observed.ok_or_else(|| {
            if fence_on_timeout {
                Error::timeout("Execution environment request timed out.")
            } else {
                Error::coded(
                    504,
                    "environment_observation_delayed",
                    "Execution environment observation timed out.",
                )
            }
        });
        guard.completed = true;
        if fence_on_timeout && result.is_err() {
            // The response boundary is ambiguous. Do not reuse request IDs on
            // this stream: a delayed response could belong to the timed-out call.
            self.stop.cancel();
        }
        result?
    }
}

async fn observe_resume<T>(
    dispatch: impl Future<Output = T>,
    storage_paused: StoragePaused<'_>,
) -> Option<T> {
    // Stay inside the existing 60-second relay request. The controller's lease
    // supervisor still stops the whole channel at the environment deadline.
    let latest = Instant::now() + Duration::from_secs(50);
    let response_window = Duration::from_secs(10);
    let mut expires = Instant::now() + response_window;
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    tokio::pin!(dispatch);
    loop {
        tokio::select! {
            result = &mut dispatch => return Some(result),
            _ = timer.tick() => {
                let at = Instant::now();
                if storage_paused() {
                    expires = latest.min(at + response_window);
                }
                if at >= expires {
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test(start_paused = true)]
    async fn a_dispatched_resume_waits_for_thaw_without_resending() {
        let (host, guest) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(host);
        let mut guest = BufReader::new(guest);
        let paused = AtomicBool::new(false);
        let storage_paused = || paused.load(Ordering::Acquire);
        let reply = async {
            assert!(wire::read(&mut guest).await.unwrap().is_some());
            paused.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_secs(15)).await;
            paused.store(false, Ordering::Release);
            wire::write(
                guest.get_mut(),
                &Event::Accepted {
                    request_id: "resume".into(),
                },
            )
            .await
            .unwrap();
        };
        let (result, ()) = tokio::join!(
            channel.resume_with_storage_pause(
                Request::ResumeTurn {
                    request_id: "resume".into(),
                    turn_id: "turn".into(),
                    plan: serde_json::json!({}),
                },
                &storage_paused
            ),
            reply,
        );
        assert!(matches!(result.unwrap(), Event::Accepted { .. }));
        assert!(!channel.stop.is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_delayed_read_does_not_fence_the_native_channel() {
        let (host, guest) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(host);
        let mut guest = BufReader::new(guest);
        let answer_late = async {
            assert!(wire::read(&mut guest).await.unwrap().is_some());
            tokio::time::sleep(std::time::Duration::from_secs(11)).await;
            wire::write(
                guest.get_mut(),
                &Event::Activity {
                    request_id: "frozen".into(),
                    jobs: false,
                    containers: false,
                    disk: None,
                },
            )
            .await
            .unwrap();
        };
        let (timed_out, ()) = tokio::join!(
            channel.observe(Request::Activity {
                request_id: "frozen".into()
            }),
            answer_late,
        );
        assert_eq!(timed_out.unwrap_err().status, 504);

        let answer = async {
            assert!(wire::read(&mut guest).await.unwrap().is_some());
            wire::write(
                guest.get_mut(),
                &Event::Activity {
                    request_id: "thawed".into(),
                    jobs: true,
                    containers: false,
                    disk: None,
                },
            )
            .await
            .unwrap();
        };
        let (reply, ()) = tokio::join!(
            channel.observe(Request::Activity {
                request_id: "thawed".into()
            }),
            answer,
        );
        assert!(matches!(reply.unwrap(), Event::Activity { jobs: true, .. }));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn guest_drains_terminal_events_after_request_stream_disconnects() {
        let terminal = drain_after_failed_write(
            Channel::attach_guest,
            &Event::TurnFailed {
                turn_id: "turn".into(),
                message: "Synthetic workload termination failure.".into(),
            },
        )
        .await;
        assert!(matches!(terminal, Some(Event::TurnFailed { .. })));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn native_drains_the_uid_after_a_failed_request() {
        let terminal = drain_after_failed_write(
            Channel::attach_native,
            &Event::ProcessUnstopped { uid: 113 },
        )
        .await;
        assert!(matches!(
            terminal,
            Some(Event::ProcessUnstopped { uid: 113 })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn failed_native_requests_bound_the_drain_even_if_the_peer_stalls() {
        let (host, _peer) = UnixStream::pair().unwrap();
        let (channel, mut incoming, _guard) = Channel::attach_native(host);
        channel.stop.cancel();
        let result = tokio::time::timeout(Duration::from_secs(3), incoming.recv())
            .await
            .unwrap();
        assert!(result.is_none());
        assert!(channel.finish_native().is_err());
    }

    /// Only Linux fails a write as soon as the peer shuts down its reads.
    #[cfg(target_os = "linux")]
    async fn drain_after_failed_write(
        attach: fn(UnixStream) -> (Channel, mpsc::Receiver<Event>, DropGuard),
        terminal: &Event,
    ) -> Option<Event> {
        let (host, mut helper) = UnixStream::pair().unwrap();
        let (channel, mut incoming, _event_reader) = attach(host);

        // Fill the event queue, leaving the last frames in the socket.
        for index in 0..40 {
            wire::write(
                &mut helper,
                &Event::Output {
                    turn_id: "turn".into(),
                    stderr: false,
                    data: index.to_string(),
                },
            )
            .await
            .unwrap();
        }
        wire::write(&mut helper, terminal).await.unwrap();

        // A concurrent fork can keep the helper socket open until exec.
        // Keep a duplicate alive to require a failed write without event EOF.
        let helper = helper.into_std().unwrap();
        let _inherited = helper.try_clone().unwrap();
        helper.shutdown(std::net::Shutdown::Read).unwrap();
        drop(helper);

        let error = channel
            .request(Request::Activity {
                request_id: "activity".into(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.message, "Execution environment disconnected.");

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for index in 0..40 {
                assert!(matches!(
                    incoming.recv().await,
                    Some(Event::Output { data, .. }) if data == index.to_string()
                ));
            }
            incoming.recv().await
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn pending_request_distinguishes_invalid_frames_from_transport_loss() {
        for (reply, status) in [
            (b"invalid\n".as_slice(), 502),
            (b"{}\n".as_slice(), 502),
            (b"{".as_slice(), 503),
        ] {
            let (host, guest) = UnixStream::pair().unwrap();
            let (channel, _events) = Channel::attach(host);
            let request = channel.request(Request::Activity {
                request_id: "activity".into(),
            });
            let respond = async move {
                let mut guest = BufReader::new(guest);
                assert!(wire::read(&mut guest).await.unwrap().is_some());
                guest.get_mut().write_all(reply).await.unwrap();
            };
            let (reply, ()) = tokio::join!(request, respond);
            assert_eq!(reply.unwrap_err().status, status);
        }
    }

    #[tokio::test]
    async fn native_eof_requires_an_acknowledged_close_and_an_intact_stream() {
        for (close, acknowledge, truncate) in [
            (true, true, false),
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            let (host, guest) = UnixStream::pair().unwrap();
            let (channel, mut incoming) = Channel::attach(host);
            let request_id = "request".to_owned();
            let request = if close {
                Request::Close {
                    request_id: request_id.clone(),
                }
            } else {
                Request::Activity {
                    request_id: request_id.clone(),
                }
            };
            let respond = async move {
                let mut guest = BufReader::new(guest);
                assert!(wire::read(&mut guest).await.unwrap().is_some());
                if acknowledge {
                    wire::write(guest.get_mut(), &Event::Accepted { request_id })
                        .await
                        .unwrap();
                }
                if truncate {
                    guest.get_mut().write_all(b"{").await.unwrap();
                }
            };
            let (reply, ()) = tokio::join!(channel.request(request), respond);
            assert_eq!(reply.is_ok(), acknowledge);
            assert!(incoming.recv().await.is_none());
            assert_eq!(
                channel.finish_native().is_ok(),
                close && acknowledge && !truncate
            );
        }
    }

    #[tokio::test]
    async fn replying_keeps_request_id_reserved_until_owner_finishes() {
        let (host, peer) = UnixStream::pair().unwrap();
        let (channel, mut events) = Channel::attach(host);
        let mut peer = BufReader::new(peer);
        let owner = channel.request(Request::Activity {
            request_id: "call".into(),
        });
        tokio::pin!(owner);
        assert!(futures_util::poll!(&mut owner).is_pending());
        let deadline = Instant::now() + Duration::from_secs(5);
        let frame = tokio::time::timeout_at(deadline, wire::read(&mut peer))
            .await
            .expect("request was not dispatched")
            .unwrap()
            .unwrap();
        assert_eq!(frame["requestId"], "call");

        wire::write(
            peer.get_mut(),
            &Event::Activity {
                request_id: "call".into(),
                jobs: false,
                containers: false,
                disk: None,
            },
        )
        .await
        .unwrap();
        // Wait for the reader to dispatch the reply without polling the owner.
        wire::write(
            peer.get_mut(),
            &Event::TurnStarted {
                turn_id: "turn".into(),
            },
        )
        .await
        .unwrap();
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("reader did not reach the event after the reply");
        assert!(matches!(event, Some(Event::TurnStarted { .. })));

        assert!(matches!(
            channel.pending.replies.lock().unwrap().get("call"),
            Some(None)
        ));
        assert!(matches!(owner.await.unwrap(), Event::Activity { .. }));
        assert!(!channel.pending.replies.lock().unwrap().contains_key("call"));
    }
}
