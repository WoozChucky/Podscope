//! Keeps the models of the core in signals. The core says how they work, in
//! [`podscope_core::model`].

use dioxus::prelude::*;
use podscope_core::model::{Model, Runner};

/// A part of the window that is drawn from a model. It belongs to the component
/// that made it, and its work ends with that component.
pub struct Part<T: Model> {
    model: Signal<T>,
    runner: Signal<Runner<T::Message>>,
    on_request: Callback<(Part<T>, T::Request)>,
}

impl<T: Model> Clone for Part<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Model> Copy for Part<T> {}

impl<T: Model> PartialEq for Part<T> {
    fn eq(&self, other: &Self) -> bool {
        self.model == other.model
    }
}

impl<T: Model> Part<T> {
    /// The model, to draw it. The component draws again when it changes.
    pub fn read(&self) -> ReadableRef<'_, Signal<T>> {
        self.model.read()
    }

    pub fn send(self, message: T::Message) {
        self.step([message]);
    }

    fn step(mut self, messages: impl IntoIterator<Item = T::Message>) {
        let mut runner = self.runner.write();
        let requests = runner.step(&mut *self.model.write(), messages);
        drop(runner);
        self.ask(requests);
    }

    fn ask(self, requests: Vec<T::Request>) {
        for request in requests {
            self.on_request.call((self, request));
        }
    }
}

/// Makes the model once, starts its work and passes on what that sends.
/// `on_request` does what the part asks of the window.
pub fn use_part<T: Model>(
    make: impl FnOnce() -> T,
    mut on_request: impl FnMut(Part<T>, T::Request) + 'static,
) -> Part<T> {
    let on_request = use_callback(move |(part, request)| on_request(part, request));
    use_hook(|| {
        let mut model = make();
        let (mut runner, mut inbox) = Runner::new();
        let requests = runner.start(&mut model);
        let part = Part {
            model: Signal::new(model),
            runner: Signal::new(runner),
            on_request,
        };
        spawn(async move {
            part.ask(requests);
            while let Some(messages) = inbox.next_batch().await {
                part.step(messages);
            }
        });
        part
    })
}
