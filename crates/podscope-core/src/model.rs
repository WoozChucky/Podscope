//! How a part of Podscope changes, whatever draws it.
//!
//! A [`Model`] is the plain state of one part, such as a table. It changes only
//! in [`Model::update`], which takes a message and does no I/O. What has to
//! happen next is left in the [`Context`]: work for the background, whose
//! results come back as messages, and requests to the window around the part.
//!
//! A front end keeps the model where its toolkit wants state to be, with a
//! [`Runner`] beside it, and passes on the messages of the [`Inbox`]:
//!
//! 1. Call `update` with a message of the user or a batch from the inbox.
//! 2. Give the context to [`Runner::run`], and do the requests it returns.
//! 3. Draw.
//!
//! Dropping the runner cancels the work of the part, except for changes that
//! were started with [`Context::finish`].

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use anyhow::Result;
use futures::channel::mpsc;
use futures::StreamExt;
use tokio::runtime::{Handle, Runtime};
use tokio::task::AbortHandle;

use crate::notice;

pub trait Model: 'static {
    type Message: Send + 'static;
    /// What the part asks of the window around it.
    type Request;

    /// Leaves the first work in `cx`. Called once, before anything else.
    fn start(&mut self, cx: &mut Context<Self>);

    fn update(&mut self, message: Self::Message, cx: &mut Context<Self>);
}

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;
type Work<M> = Box<dyn FnOnce(Out<M>) -> Job + Send>;

enum Effect<M> {
    Start(&'static str, Work<M>),
    Stop(&'static str),
    Finish(Work<M>),
}

/// What an update wants to happen next.
pub struct Context<T: Model + ?Sized> {
    effects: Vec<Effect<T::Message>>,
    requests: Vec<T::Request>,
}

impl<T: Model + ?Sized> Default for Context<T> {
    fn default() -> Self {
        Self {
            effects: Vec::new(),
            requests: Vec::new(),
        }
    }
}

impl<T: Model + ?Sized> Context<T> {
    /// Runs `work` in the background. It ends with the part, or when other work
    /// is started under the same name.
    pub fn start<F>(
        &mut self,
        name: &'static str,
        work: impl FnOnce(Out<T::Message>) -> F + Send + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        let work: Work<_> = Box::new(move |out| Box::pin(work(out)));
        self.effects.push(Effect::Start(name, work));
    }

    /// Cancels the work of this name, if it still runs.
    pub fn stop(&mut self, name: &'static str) {
        self.effects.push(Effect::Stop(name));
    }

    /// Runs a change to `cluster` to its end, whatever becomes of the part.
    ///
    /// The result comes back as a message. If the part is gone by then,
    /// `describe` says what to show in the window instead.
    pub fn finish<R: Send + 'static>(
        &mut self,
        cluster: &str,
        work: impl Future<Output = Result<R>> + Send + 'static,
        describe: impl FnOnce(&Result<R>) -> (bool, String) + Send + 'static,
        message: impl FnOnce(Result<R>) -> T::Message + Send + 'static,
    ) {
        let cluster = cluster.to_string();
        let running = notice::Running::new();
        self.effects.push(Effect::Finish(Box::new(move |out| {
            Box::pin(async move {
                let result = tokio::spawn(work).await;
                let result = result.unwrap_or_else(|e| Err(anyhow::anyhow!(e)));
                drop(running);
                let (ok, text) = describe(&result);
                if !out.send(message(result)) {
                    notice::show(ok, format!("{cluster}: {text}"));
                }
            })
        })));
    }

    /// Asks the window for something.
    pub fn request(&mut self, request: T::Request) {
        self.requests.push(request);
    }

    /// The names of the work that was started, for tests.
    pub fn started(&self) -> Vec<&'static str> {
        let names = self.effects.iter().filter_map(|effect| match effect {
            Effect::Start(name, _) => Some(*name),
            _ => None,
        });
        names.collect()
    }

    /// How many changes to a cluster were started, for tests.
    pub fn changes(&self) -> usize {
        let is_change = |effect: &&Effect<_>| matches!(effect, Effect::Finish(_));
        self.effects.iter().filter(is_change).count()
    }

    /// Takes the requests to the window.
    pub fn take_requests(&mut self) -> Vec<T::Request> {
        std::mem::take(&mut self.requests)
    }
}

/// Where work sends its messages.
pub struct Out<M>(mpsc::UnboundedSender<M>);

impl<M> Clone for Out<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M> Out<M> {
    /// Returns whether the part is still there.
    pub fn send(&self, message: M) -> bool {
        self.0.unbounded_send(message).is_ok()
    }
}

/// The messages for a part, from its work.
pub struct Inbox<M>(mpsc::UnboundedReceiver<M>);

impl<M> Inbox<M> {
    /// Waits for a message and takes all others that are there too, so that a
    /// front end draws once for all of them. `None` when no more can come.
    pub async fn next_batch(&mut self) -> Option<Vec<M>> {
        let mut batch = vec![self.0.next().await?];
        while let Ok(message) = self.0.try_recv() {
            batch.push(message);
        }
        Some(batch)
    }
}

/// Runs the work of one part.
pub struct Runner<M> {
    out: Out<M>,
    tasks: HashMap<&'static str, AbortHandle>,
}

impl<M: Send + 'static> Runner<M> {
    pub fn new() -> (Self, Inbox<M>) {
        let (sender, receiver) = mpsc::unbounded();
        let runner = Self {
            out: Out(sender),
            tasks: HashMap::new(),
        };
        (runner, Inbox(receiver))
    }

    /// Does what an update left in `cx` and returns the requests to the window.
    pub fn run<T: Model<Message = M>>(&mut self, mut cx: Context<T>) -> Vec<T::Request> {
        for effect in cx.effects.drain(..) {
            match effect {
                Effect::Start(name, work) => {
                    let task = handle().spawn(work(self.out.clone())).abort_handle();
                    if let Some(old) = self.tasks.insert(name, task) {
                        old.abort();
                    }
                }
                Effect::Stop(name) => {
                    if let Some(task) = self.tasks.remove(name) {
                        task.abort();
                    }
                }
                Effect::Finish(work) => {
                    handle().spawn(work(self.out.clone()));
                }
            }
        }
        cx.requests
    }
}

impl<M> Drop for Runner<M> {
    fn drop(&mut self) {
        for task in self.tasks.values() {
            task.abort();
        }
    }
}

/// The runtime for all work of the core. It does not depend on what the toolkit
/// of the front end runs its own tasks on.
pub fn handle() -> &'static Handle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    let start = || Runtime::new().expect("start the background runtime");
    RUNTIME.get_or_init(start).handle()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[derive(Default)]
    struct Counter {
        total: u32,
        done: Option<bool>,
    }

    enum Message {
        Count(u32),
        Restart,
        Change,
        Changed(Result<()>),
    }

    impl Model for Counter {
        type Message = Message;
        type Request = &'static str;

        fn start(&mut self, cx: &mut Context<Self>) {
            cx.start("count", |out| async move {
                for n in [1, 2, 3] {
                    out.send(Message::Count(n));
                }
            });
        }

        fn update(&mut self, message: Message, cx: &mut Context<Self>) {
            match message {
                Message::Count(n) => self.total += n,
                Message::Restart => {
                    cx.start("count", |out| async move {
                        out.send(Message::Count(100));
                    });
                    cx.request("restarted");
                }
                Message::Change => cx.finish(
                    "dev",
                    async {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(())
                    },
                    |_| (true, "changed by a part that is gone".to_string()),
                    Message::Changed,
                ),
                Message::Changed(result) => self.done = Some(result.is_ok()),
            }
        }
    }

    fn step(
        model: &mut Counter,
        runner: &mut Runner<Message>,
        messages: Vec<Message>,
    ) -> Vec<&'static str> {
        let mut cx = Context::default();
        for message in messages {
            model.update(message, &mut cx);
        }
        runner.run(cx)
    }

    #[test]
    fn work_comes_back_as_messages() {
        let (mut runner, mut inbox) = Runner::new();
        let (mut model, mut cx) = (Counter::default(), Context::default());
        model.start(&mut cx);
        assert_eq!(cx.started(), ["count"]);
        runner.run(cx);
        while model.total < 6 {
            let batch = futures::executor::block_on(inbox.next_batch()).unwrap();
            step(&mut model, &mut runner, batch);
        }
        assert_eq!(
            step(&mut model, &mut runner, vec![Message::Restart]),
            ["restarted"]
        );
        let batch = futures::executor::block_on(inbox.next_batch()).unwrap();
        step(&mut model, &mut runner, batch);
        assert_eq!(model.total, 106);
    }

    #[test]
    fn work_ends_with_its_part_but_a_change_does_not() {
        struct SetOnDrop(std::sync::mpsc::Sender<()>);
        impl Drop for SetOnDrop {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (gone, is_gone) = std::sync::mpsc::channel();
        let (mut runner, inbox) = Runner::new();
        let mut cx = Context::<Counter>::default();
        let guard = SetOnDrop(gone);
        cx.start("wait", move |_| async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        Counter::default().update(Message::Change, &mut cx);
        assert_eq!(cx.changes(), 1);
        runner.run(cx);
        let notices = notice::subscribe();
        drop((runner, inbox));
        is_gone
            .recv_timeout(Duration::from_secs(5))
            .expect("the work is cancelled");
        let notice = notices.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            (notice.ok, notice.text.as_str()),
            (true, "dev: changed by a part that is gone")
        );
    }
}
