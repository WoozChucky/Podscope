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
//! 1. Once, call [`Runner::start`].
//! 2. Give messages of the user and batches of the inbox to [`Runner::step`].
//! 3. Do the requests to the window that both return, then draw.
//!
//! Dropping the runner cancels the work of the part, except for changes that
//! were started with [`Context::finish`].

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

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

    /// Brings what is derived from the state up to date. Called once after all
    /// messages of a batch, before drawing.
    fn settle(&mut self) {}
}

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;
type Work<M> = Box<dyn FnOnce(Out<M>) -> Job + Send>;
/// Something that is over at once.
type Write<M> = Box<dyn FnOnce(&Out<M>)>;

enum Effect<M> {
    Start(&'static str, u64, Work<M>),
    Stop(&'static str, u64),
    Finish(Work<M>),
    Save(Write<M>),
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
        self.start_for(name, 0, work);
    }

    /// Like [`Context::start`], for one of several things that each have their
    /// own work of this name.
    pub fn start_for<F>(
        &mut self,
        name: &'static str,
        id: u64,
        work: impl FnOnce(Out<T::Message>) -> F + Send + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        let work: Work<_> = Box::new(move |out| Box::pin(work(out)));
        self.effects.push(Effect::Start(name, id, work));
    }

    /// Cancels the work of this name, if it still runs.
    pub fn stop(&mut self, name: &'static str) {
        self.stop_for(name, 0);
    }

    pub fn stop_for(&mut self, name: &'static str, id: u64) {
        self.effects.push(Effect::Stop(name, id));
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
        let running = notice::Running::new(cluster);
        let cluster = cluster.to_string();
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

    /// Writes to the settings, or does something else that is over at once, in
    /// the order of the calls.
    pub fn save(&mut self, write: impl FnOnce() + 'static) {
        self.effects.push(Effect::Save(Box::new(|_| write())));
    }

    /// Like [`Context::save`], for something that can fail or has a result. It
    /// comes back as a message.
    pub fn save_then(&mut self, write: impl FnOnce() -> T::Message + 'static) {
        self.effects.push(Effect::Save(Box::new(|out| {
            out.send(write());
        })));
    }

    /// Updates a part inside this one. Its messages come back through `wrap`,
    /// and `ask` turns its requests into those of this part.
    pub fn part<P: Model>(
        &mut self,
        wrap: fn(P::Message) -> T::Message,
        ask: fn(P::Request) -> T::Request,
        update: impl FnOnce(&mut Context<P>),
    ) {
        let mut inner = Context::default();
        update(&mut inner);
        let inner_out = move |out: Out<T::Message>| -> Out<P::Message> {
            Out(Arc::new(move |message| out.send(wrap(message))))
        };
        let outer = move |work: Work<P::Message>| -> Work<T::Message> {
            Box::new(move |out| work(inner_out(out)))
        };
        self.effects
            .extend(inner.effects.into_iter().map(|effect| match effect {
                Effect::Start(name, id, work) => Effect::Start(name, id, outer(work)),
                Effect::Stop(name, id) => Effect::Stop(name, id),
                Effect::Finish(work) => Effect::Finish(outer(work)),
                Effect::Save(write) => {
                    Effect::Save(Box::new(move |out| write(&inner_out(out.clone()))))
                }
            }));
        self.requests.extend(inner.requests.into_iter().map(ask));
    }

    /// Asks the window for something.
    pub fn request(&mut self, request: T::Request) {
        self.requests.push(request);
    }

    /// The names of the work that was started, for tests.
    pub fn started(&self) -> Vec<&'static str> {
        let names = self.effects.iter().filter_map(|effect| match effect {
            Effect::Start(name, ..) => Some(*name),
            _ => None,
        });
        names.collect()
    }

    /// How many changes to a cluster were started, for tests.
    pub fn changes(&self) -> usize {
        let is_change = |effect: &&Effect<_>| matches!(effect, Effect::Finish(_));
        self.effects.iter().filter(is_change).count()
    }

    /// The requests so far, for a part to handle those of a part inside it.
    pub(crate) fn requests_mut(&mut self) -> &mut Vec<T::Request> {
        &mut self.requests
    }

    /// Takes the requests to the window.
    pub fn take_requests(&mut self) -> Vec<T::Request> {
        std::mem::take(&mut self.requests)
    }
}

/// Where work sends its messages.
pub struct Out<M>(Arc<dyn Fn(M) -> bool + Send + Sync>);

impl<M> Clone for Out<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M> Out<M> {
    /// Returns whether the part is still there.
    pub fn send(&self, message: M) -> bool {
        (self.0)(message)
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
    tasks: HashMap<(&'static str, u64), AbortHandle>,
}

impl<M: Send + 'static> Runner<M> {
    pub fn new() -> (Self, Inbox<M>) {
        let (sender, receiver) = mpsc::unbounded();
        let runner = Self {
            out: Out(Arc::new(move |message| {
                sender.unbounded_send(message).is_ok()
            })),
            tasks: HashMap::new(),
        };
        (runner, Inbox(receiver))
    }

    /// Starts the work of a new part.
    pub fn start<T: Model<Message = M>>(&mut self, model: &mut T) -> Vec<T::Request> {
        let mut cx = Context::default();
        model.start(&mut cx);
        model.settle();
        self.run(cx)
    }

    /// Brings the part up to date with these messages.
    pub fn step<T: Model<Message = M>>(
        &mut self,
        model: &mut T,
        messages: impl IntoIterator<Item = M>,
    ) -> Vec<T::Request> {
        let mut cx = Context::default();
        for message in messages {
            model.update(message, &mut cx);
        }
        model.settle();
        self.run(cx)
    }

    /// Does what an update left in `cx` and returns the requests to the window.
    fn run<T: Model<Message = M>>(&mut self, mut cx: Context<T>) -> Vec<T::Request> {
        for effect in cx.effects.drain(..) {
            match effect {
                Effect::Start(name, id, work) => {
                    let task = handle().spawn(work(self.out.clone())).abort_handle();
                    if let Some(old) = self.tasks.insert((name, id), task) {
                        old.abort();
                    }
                }
                Effect::Stop(name, id) => {
                    if let Some(task) = self.tasks.remove(&(name, id)) {
                        task.abort();
                    }
                }
                Effect::Save(write) => write(&self.out),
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

    #[test]
    fn work_comes_back_as_messages() {
        let (mut runner, mut inbox) = Runner::new();
        let mut model = Counter::default();
        runner.start(&mut model);
        while model.total < 6 {
            let batch = futures::executor::block_on(inbox.next_batch()).unwrap();
            runner.step(&mut model, batch);
        }
        assert_eq!(runner.step(&mut model, [Message::Restart]), ["restarted"]);
        let batch = futures::executor::block_on(inbox.next_batch()).unwrap();
        runner.step(&mut model, batch);
        assert_eq!(model.total, 106);
    }

    #[test]
    fn what_was_saved_comes_back_as_a_message_also_from_a_part_inside() {
        struct Outer(Counter);
        impl Model for Outer {
            type Message = Message;
            type Request = &'static str;

            fn start(&mut self, _: &mut Context<Self>) {}

            fn update(&mut self, message: Message, cx: &mut Context<Self>) {
                let update = |cx: &mut Context<Counter>| self.0.update(message, cx);
                cx.part(|message| message, |request| request, update);
            }
        }
        let (mut runner, mut inbox) = Runner::new();
        let mut cx = Context::<Outer>::default();
        cx.part(
            |message| message,
            |request| request,
            |cx: &mut Context<Counter>| cx.save_then(|| Message::Count(7)),
        );
        runner.run(cx);
        let mut outer = Outer(Counter::default());
        let batch = futures::executor::block_on(inbox.next_batch()).unwrap();
        runner.step(&mut outer, batch);
        assert_eq!(outer.0.total, 7);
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
        // Other tests can show notices of their own.
        let mut notices = notice::subscribe()
            .filter(|notice| futures::future::ready(notice.text.contains("changed by")));
        drop((runner, inbox));
        is_gone
            .recv_timeout(Duration::from_secs(5))
            .expect("the work is cancelled");
        let notice = futures::executor::block_on(notices.next()).unwrap();
        assert_eq!(
            (notice.ok, notice.text.as_str()),
            (true, "dev: changed by a part that is gone")
        );
    }
}
