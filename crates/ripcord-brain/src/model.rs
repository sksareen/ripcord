//! The one thing the brain needs from a language model: text in, streamed text out.
//!
//! Adapters for real providers live behind cargo features. Everything else in this crate, and
//! every test, works against these two traits.
//!
//! The contract is pull-based and non-blocking, like the rest of the engine: [`ChatStream::poll`]
//! returns at once, with [`StreamPoll::Pending`] when nothing has arrived. Dropping a stream
//! cancels the request.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// Instructions that do not change between requests. Adapters that support prompt caching
    /// cache this part.
    pub system: String,
    /// The request and the screen. Different every time.
    pub user: String,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamPoll {
    /// The next piece of the reply. Pieces can split anywhere, including inside a word.
    Delta(String),
    /// Nothing new yet.
    Pending,
    /// The reply is complete.
    Done,
    /// The reply will not complete. Polling again returns the same failure.
    Failed(String),
}

pub trait ChatStream {
    fn poll(&mut self) -> StreamPoll;
}

pub trait ChatModel {
    /// Send a request. Must return quickly: the network happens behind the stream.
    fn start(&self, request: ChatRequest) -> Box<dyn ChatStream>;

    /// A short name for logs, such as `anthropic/claude-opus-5-5` or `ollama/qwen3:4b`.
    fn name(&self) -> String;
}

impl<M: ChatModel + ?Sized> ChatModel for Box<M> {
    fn start(&self, request: ChatRequest) -> Box<dyn ChatStream> {
        (**self).start(request)
    }

    fn name(&self) -> String {
        (**self).name()
    }
}

impl<M: ChatModel + ?Sized> ChatModel for Arc<M> {
    fn start(&self, request: ChatRequest) -> Box<dyn ChatStream> {
        (**self).start(request)
    }

    fn name(&self) -> String {
        (**self).name()
    }
}

enum Piece {
    Delta(String),
    Done,
    Failed(String),
}

/// The writing end of a [`ChannelStream`], held by the thread that talks to the provider.
pub struct StreamSink {
    tx: Sender<Piece>,
    cancelled: Arc<AtomicBool>,
}

impl StreamSink {
    /// Pass on a piece of the reply. Returns `false` once the reader has gone away, which is the
    /// signal to stop reading from the network.
    pub fn delta(&self, text: impl Into<String>) -> bool {
        !self.is_cancelled() && self.tx.send(Piece::Delta(text.into())).is_ok()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn done(self) {
        self.tx.send(Piece::Done).ok();
    }

    pub fn fail(self, reason: impl Into<String>) {
        self.tx.send(Piece::Failed(reason.into())).ok();
    }
}

/// A [`ChatStream`] fed from another thread.
pub struct ChannelStream {
    rx: Receiver<Piece>,
    cancelled: Arc<AtomicBool>,
    ended: Option<StreamPoll>,
}

impl ChatStream for ChannelStream {
    fn poll(&mut self) -> StreamPoll {
        if let Some(end) = &self.ended {
            return end.clone();
        }
        let end = match self.rx.try_recv() {
            Ok(Piece::Delta(text)) => return StreamPoll::Delta(text),
            Err(TryRecvError::Empty) => return StreamPoll::Pending,
            Ok(Piece::Done) => StreamPoll::Done,
            Ok(Piece::Failed(reason)) => StreamPoll::Failed(reason),
            Err(TryRecvError::Disconnected) => StreamPoll::Failed("the model connection ended early".into()),
        };
        self.ended = Some(end.clone());
        end
    }
}

impl Drop for ChannelStream {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// A connected sink and stream.
pub fn channel() -> (StreamSink, ChannelStream) {
    let (tx, rx) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    (
        StreamSink {
            tx,
            cancelled: cancelled.clone(),
        },
        ChannelStream {
            rx,
            cancelled,
            ended: None,
        },
    )
}

/// Run `work` on a new thread and return the stream it writes to. This is how a blocking or
/// async provider client becomes a [`ChatStream`].
pub fn spawn_stream(work: impl FnOnce(StreamSink) + Send + 'static) -> Box<dyn ChatStream> {
    let (sink, stream) = channel();
    std::thread::Builder::new()
        .name("ripcord-model".into())
        .spawn(move || work(sink))
        .ok();
    // If the thread could not start, the sink was dropped and the stream reports a failure.
    Box::new(stream)
}

/// Scripted models for tests and benchmarks. No network, no threads, fully deterministic.
pub mod fake {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[derive(Debug, Clone, PartialEq)]
    pub enum Chunk {
        Text(String),
        /// Answer `Pending` once, as a slow network would.
        Pause,
        Fail(String),
    }

    /// A reply delivered in one piece.
    pub fn whole(text: &str) -> Vec<Chunk> {
        vec![Chunk::Text(text.to_string())]
    }

    /// A reply delivered `size` characters at a time with a pause before every piece, so that
    /// commands arrive split in awkward places.
    pub fn dribble(text: &str, size: usize) -> Vec<Chunk> {
        let chars: Vec<char> = text.chars().collect();
        chars
            .chunks(size.max(1))
            .flat_map(|piece| [Chunk::Pause, Chunk::Text(piece.iter().collect())])
            .collect()
    }

    type Responder = Box<dyn Fn(&ChatRequest, usize) -> Vec<Chunk> + Send + Sync>;

    /// Answers each request from a script, and remembers every request it was sent.
    pub struct ScriptedModel {
        respond: Responder,
        seen: Arc<Mutex<Vec<ChatRequest>>>,
    }

    impl ScriptedModel {
        /// Reply to the first request with the first script, the second with the second, and so
        /// on. Requests past the end of the list fail.
        pub fn replies(replies: Vec<Vec<Chunk>>) -> Self {
            Self::respond(move |_, call| {
                replies
                    .get(call)
                    .cloned()
                    .unwrap_or_else(|| vec![Chunk::Fail(format!("no reply scripted for call {}", call + 1))])
            })
        }

        /// Reply by looking at the request. `call` counts from zero.
        pub fn respond(respond: impl Fn(&ChatRequest, usize) -> Vec<Chunk> + Send + Sync + 'static) -> Self {
            Self {
                respond: Box::new(respond),
                seen: Arc::default(),
            }
        }

        /// A handle on the requests this model receives, usable after the model has been moved
        /// into a planner.
        pub fn requests(&self) -> Arc<Mutex<Vec<ChatRequest>>> {
            self.seen.clone()
        }
    }

    impl ChatModel for ScriptedModel {
        fn start(&self, request: ChatRequest) -> Box<dyn ChatStream> {
            let mut seen = self.seen.lock().expect("no test panics while holding this");
            let chunks = (self.respond)(&request, seen.len());
            seen.push(request);
            Box::new(ScriptedStream {
                chunks: chunks.into(),
                failed: None,
            })
        }

        fn name(&self) -> String {
            "scripted".into()
        }
    }

    struct ScriptedStream {
        chunks: VecDeque<Chunk>,
        failed: Option<String>,
    }

    impl ChatStream for ScriptedStream {
        fn poll(&mut self) -> StreamPoll {
            if let Some(reason) = &self.failed {
                return StreamPoll::Failed(reason.clone());
            }
            match self.chunks.pop_front() {
                Some(Chunk::Text(text)) => StreamPoll::Delta(text),
                Some(Chunk::Pause) => StreamPoll::Pending,
                Some(Chunk::Fail(reason)) => {
                    self.failed = Some(reason.clone());
                    StreamPoll::Failed(reason)
                }
                None => StreamPoll::Done,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn drain(stream: &mut dyn ChatStream) -> (String, StreamPoll) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut text = String::new();
        loop {
            match stream.poll() {
                StreamPoll::Delta(d) => text.push_str(&d),
                StreamPoll::Pending => {
                    assert!(Instant::now() < deadline, "stream never ended");
                    std::thread::sleep(Duration::from_millis(1));
                }
                end => return (text, end),
            }
        }
    }

    #[test]
    fn a_spawned_stream_delivers_text_then_done() {
        let mut stream = spawn_stream(|sink| {
            sink.delta("click ");
            sink.delta("3\n");
            sink.done();
        });
        assert_eq!(drain(stream.as_mut()), ("click 3\n".into(), StreamPoll::Done));
        assert_eq!(stream.poll(), StreamPoll::Done);
    }

    #[test]
    fn a_worker_that_dies_reads_as_a_failure() {
        let mut stream = spawn_stream(|sink| {
            sink.delta("click");
            drop(sink);
        });
        let (text, end) = drain(stream.as_mut());
        assert_eq!(text, "click");
        assert!(matches!(end, StreamPoll::Failed(_)));
    }

    #[test]
    fn dropping_the_stream_tells_the_worker_to_stop() {
        let (sink, stream) = channel();
        assert!(sink.delta("a"));
        drop(stream);
        assert!(sink.is_cancelled());
        assert!(!sink.delta("b"));
    }

    #[test]
    fn scripted_models_answer_in_order_and_keep_the_requests() {
        use fake::*;
        let model = ScriptedModel::replies(vec![dribble("look\n", 2), whole("done\n")]);
        let seen = model.requests();
        let ask = |user: &str| ChatRequest {
            system: "s".into(),
            user: user.into(),
            max_tokens: 10,
        };
        let mut first = model.start(ask("one"));
        assert_eq!(first.poll(), StreamPoll::Pending);
        assert_eq!(drain(first.as_mut()), ("look\n".into(), StreamPoll::Done));
        let mut second = model.start(ask("two"));
        assert_eq!(drain(second.as_mut()), ("done\n".into(), StreamPoll::Done));
        let mut third = model.start(ask("three"));
        assert!(matches!(drain(third.as_mut()).1, StreamPoll::Failed(_)));
        let users: Vec<String> = seen.lock().unwrap().iter().map(|r| r.user.clone()).collect();
        assert_eq!(users, ["one", "two", "three"]);
    }
}
