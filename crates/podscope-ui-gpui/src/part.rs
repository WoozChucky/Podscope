//! Keeps the models of the core in entities. The core says how they work, in
//! [`podscope_core::model`].

use std::rc::Rc;

use gpui_kit::{Context, Task};
use podscope_core::model::{Model, Runner};

type OnRequest<T> = Rc<dyn Fn(&mut Part<T>, <T as Model>::Request, &mut Context<Part<T>>)>;

/// A part of the window that is drawn from a model. Its work ends when the
/// entity is dropped.
pub struct Part<T: Model> {
    model: T,
    runner: Runner<T::Message>,
    on_request: OnRequest<T>,
    _inbox: Task<()>,
}

impl<T: Model> Part<T> {
    /// Starts the work of the model and passes on what that sends.
    /// `on_request` does what the part asks of the window.
    pub fn new(
        mut model: T,
        on_request: impl Fn(&mut Self, T::Request, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let (mut runner, mut inbox) = Runner::new();
        let requests = runner.start(&mut model);
        let mut part = Self {
            model,
            runner,
            on_request: Rc::new(on_request),
            _inbox: cx.spawn(async move |part, cx| {
                while let Some(messages) = inbox.next_batch().await {
                    if part.update(cx, |part, cx| part.step(messages, cx)).is_err() {
                        return;
                    }
                }
            }),
        };
        part.ask(requests, cx);
        part
    }

    /// The model, to draw it. Who draws it observes the entity.
    pub fn model(&self) -> &T {
        &self.model
    }

    pub fn send(&mut self, message: T::Message, cx: &mut Context<Self>) {
        self.step([message], cx);
    }

    fn step(&mut self, messages: impl IntoIterator<Item = T::Message>, cx: &mut Context<Self>) {
        let requests = self.runner.step(&mut self.model, messages);
        cx.notify();
        self.ask(requests, cx);
    }

    fn ask(&mut self, requests: Vec<T::Request>, cx: &mut Context<Self>) {
        let on_request = self.on_request.clone();
        for request in requests {
            on_request(self, request, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use gpui_kit::{AppContext, TestAppContext};
    use podscope_core::model;

    use super::*;

    /// Its work goes on until it is stopped, and holds on to the `Arc`.
    struct Endless(Arc<()>);

    impl Model for Endless {
        type Message = ();
        type Request = ();

        fn start(&mut self, cx: &mut model::Context<Self>) {
            let held = self.0.clone();
            cx.start("wait", |_out| async move {
                std::future::pending::<()>().await;
                drop(held);
            });
        }

        fn update(&mut self, (): (), _: &mut model::Context<Self>) {}
    }

    #[gpui_kit::test]
    fn the_work_ends_with_the_entity(cx: &mut TestAppContext) {
        let held = Arc::new(());
        let part = cx.new(|cx| Part::new(Endless(held.clone()), |_, (), _| {}, cx));
        cx.run_until_parked();
        assert_eq!(Arc::strong_count(&held), 3);

        // Entities are let go of at the end of an update.
        cx.update(|_| drop(part));
        // The runtime of the core lets go of it in a thread of its own.
        let start = Instant::now();
        while Arc::strong_count(&held) > 1 && start.elapsed() < Duration::from_secs(5) {
            std::thread::yield_now();
        }
        assert_eq!(Arc::strong_count(&held), 1);
    }
}
