//! The review of a manifest before it replaces an object: what will change, and
//! the only way to save it.

use std::sync::Arc;

use anyhow::Result;
use kube::Client;
use podscope_kube::manifest::{self, Proposal, Review, Saved};
use serde_json::Value;

use crate::blocked;
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::review::{compare, Comparison, Row, MAX_LINES};

pub const REVIEW: &str = "Review changes";
pub const BACK: &str = "Back to editing";
pub const LOAD_AGAIN: &str = "Load again";
pub const COPY_TEXT: &str = "Copy my text";

/// The name of the work, for [`Context::stop`].
const WORK: &str = "review";

/// What a review was asked for.
pub struct Asked {
    pub yaml: String,
    /// For a manifest that does not name one.
    pub namespace: Option<String>,
    /// The object that was edited. Without one, the manifest replaces what
    /// happens to have its name.
    pub opened: Option<Arc<Value>>,
}

/// What came out of a review, ready to draw.
pub struct Found {
    /// Such as "Deployment web".
    object: String,
    comparison: Comparison,
    is_secret: bool,
    /// What can be saved. `None` if somebody else changed the object.
    proposal: Option<Arc<Proposal>>,
}

/// A review from the click on **Review changes** until the change is saved.
pub struct Reviewing {
    conn: ClusterConn,
    /// Tells this review from an earlier one.
    number: u32,
    asked: Arc<Asked>,
    found: Option<Found>,
    /// Counts what came out of this review.
    times: u32,
    /// Whether the review is there to be drawn. The editor is, otherwise.
    is_shown: bool,
    is_reading: bool,
    is_saving: bool,
    /// Whether the object changed between the last review and saving.
    is_again: bool,
    pub error: Option<String>,
}

pub enum ReviewMessage {
    /// Show the equal lines that are folded in this row.
    OpenFold(usize),
    Save,
    Back,
    LoadAgain,
    Found(u32, Result<Found>),
    Saved(u32, Result<Saved>),
}

/// What the part around a review has to do. The review is over then.
#[derive(Debug, PartialEq)]
pub enum ReviewRequest {
    /// Show the editor again, with what went wrong.
    Back(Option<String>),
    LoadAgain,
    /// Good news, or bad news of a review that nobody waited for.
    Over(bool, String),
}

/// The outcome of saving, for the place above the table.
fn describe(result: &Result<Saved>) -> (bool, String) {
    match result {
        Ok(Saved::Saved { text, as_reviewed }) if *as_reviewed => (true, text.clone()),
        Ok(Saved::Saved { text, .. }) => {
            let more = "The cluster saved something else than the review showed, so look at it.";
            (true, format!("{text}. {more}"))
        }
        Ok(Saved::Outdated(object)) => {
            let text = format!("{object} changed after the review, so nothing was saved.");
            (false, text)
        }
        Err(e) => (false, format!("{e:#}")),
    }
}

/// Asks the API server and compares. Nothing changes in the cluster.
async fn find(client: Client, asked: Arc<Asked>) -> Result<Found> {
    let namespace = asked.namespace.as_deref();
    let opened = asked.opened.as_deref();
    let review = manifest::review(&client, &asked.yaml, namespace, opened).await?;
    // Large objects take a while.
    let found = tokio::task::spawn_blocking(move || match review {
        Review::Ready(proposal) => Found {
            object: proposal.object.clone(),
            comparison: compare(&proposal.now, &proposal.after),
            is_secret: is_secret(&proposal.now),
            proposal: Some(Arc::new(proposal)),
        },
        Review::Outdated {
            object,
            opened,
            now,
        } => Found {
            object,
            comparison: compare(&opened, &now),
            is_secret: is_secret(&now),
            proposal: None,
        },
    });
    Ok(found.await?)
}

fn is_secret(object: &Value) -> bool {
    object["kind"] == "Secret"
}

impl Reviewing {
    /// The first review. The editor stays until it is there.
    pub fn new(conn: &ClusterConn, number: u32, asked: Asked) -> Self {
        Self {
            conn: conn.clone(),
            number,
            asked: Arc::new(asked),
            found: None,
            times: 0,
            is_shown: false,
            is_reading: false,
            is_saving: false,
            is_again: false,
            error: None,
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.is_reading = true;
        let (client, asked, number) = (self.conn.client.clone(), self.asked.clone(), self.number);
        cx.start(WORK, move |out| async move {
            out.send(ReviewMessage::Found(number, find(client, asked).await));
        });
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let proposal = self.found.as_ref().and_then(|found| found.proposal.clone());
        let (true, Some(proposal)) = (self.can_save(), proposal) else {
            return;
        };
        self.is_saving = true;
        self.error = None;
        let (client, number) = (self.conn.client.clone(), self.number);
        cx.finish(
            &self.conn.context.name,
            async move { manifest::save(&client, &proposal).await },
            describe,
            move |result| ReviewMessage::Saved(number, result),
        );
    }

    fn saved(&mut self, result: Result<Saved>, cx: &mut Context<Self>) {
        self.is_saving = false;
        if result.is_err() {
            // Permissions may be others now.
            self.conn.access.forget();
        }
        match result {
            Ok(Saved::Outdated(_)) => {
                self.is_again = true;
                self.read(cx);
            }
            Err(e) if self.is_shown => self.error = Some(format!("{e:#}")),
            Err(e) => cx.request(ReviewRequest::Back(Some(format!("{e:#}")))),
            Ok(Saved::Saved { .. }) => {
                let (ok, text) = describe(&result);
                cx.request(ReviewRequest::Over(ok, text));
            }
        }
    }

    /// Another one whenever there is something new to look at.
    pub fn id(&self) -> u64 {
        (u64::from(self.number) << 32) + u64::from(self.times)
    }

    /// What to draw instead of the editor, once it is there.
    pub fn shown(&self) -> Option<&Found> {
        self.found.as_ref().filter(|_| self.is_shown)
    }

    /// What is going on, for a button.
    pub fn busy_label(&self) -> &'static str {
        if self.is_saving {
            "Saving…"
        } else {
            "Reviewing…"
        }
    }

    pub fn is_busy(&self) -> bool {
        self.is_saving || self.is_reading
    }

    pub fn can_save(&self) -> bool {
        let found = self.found.as_ref();
        let is_new = found.is_some_and(|f| f.proposal.is_some() && f.comparison.changes > 0);
        is_new && !self.is_busy()
    }

    /// Why nothing can be saved in this cluster, if so. A review still works.
    pub fn blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    /// What the user should know before saving, or why that is not possible.
    pub fn remarks(&self) -> Vec<String> {
        let Some(found) = &self.found else {
            return Vec::new();
        };
        let object = &found.object;
        let mut remarks = Vec::new();
        match &found.proposal {
            None => remarks.push(format!(
                "{object} has changed in the cluster since you opened it, so your text cannot be saved. This is what changed. {LOAD_AGAIN} replaces your text, so copy it first if you still need it."
            )),
            Some(proposal) => {
                if self.is_again {
                    remarks.push(format!(
                        "{object} changed in the cluster after the last review, so nothing was saved. This is a new review."
                    ));
                }
                if self.asked.opened.is_none() {
                    remarks.push(format!(
                        "{object} exists already. Saving replaces all of it with your text."
                    ));
                }
                if !proposal.is_tried {
                    remarks.push("A webhook of this cluster does not support trying a change. This compares with your text, and the cluster may still change it when you save.".into());
                }
            }
        }
        if found.comparison.is_shortened {
            remarks.push(format!(
                "This object has more than {MAX_LINES} lines, so only the changed parts are shown."
            ));
        }
        remarks
    }
}

impl Found {
    pub fn title(&self) -> String {
        match self.proposal {
            Some(_) => format!("Review {}", self.object),
            None => format!("{} has changed", self.object),
        }
    }

    pub fn changes(&self) -> String {
        match self.comparison.changes {
            0 => "Nothing changes".into(),
            1 => "1 change".into(),
            count => format!("{count} changes"),
        }
    }

    /// What is on the two sides.
    pub fn headings(&self) -> [&'static str; 2] {
        match &self.proposal {
            Some(proposal) if proposal.is_tried => ["Now", "After saving"],
            Some(_) => ["Now", "Your text"],
            None => ["When you opened it", "Now"],
        }
    }

    pub fn rows(&self) -> &[Row] {
        &self.comparison.rows
    }

    /// Whether the text can only be copied, or the object loaded again.
    pub fn is_outdated(&self) -> bool {
        self.proposal.is_none()
    }

    /// Whether the text holds something that has to stay out of the history of
    /// the clipboard.
    pub fn is_secret(&self) -> bool {
        self.is_secret
    }
}

impl Model for Reviewing {
    type Message = ReviewMessage;
    type Request = ReviewRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.read(cx);
    }

    fn update(&mut self, message: ReviewMessage, cx: &mut Context<Self>) {
        match message {
            ReviewMessage::OpenFold(at) => {
                if let Some(found) = &mut self.found {
                    found.comparison.open(at);
                }
            }
            ReviewMessage::Save => self.save(cx),
            // The outcome will come to the editor.
            ReviewMessage::Back if self.is_saving => self.is_shown = false,
            ReviewMessage::Back => cx.request(ReviewRequest::Back(None)),
            ReviewMessage::LoadAgain => cx.request(ReviewRequest::LoadAgain),
            ReviewMessage::Found(_, Ok(found)) => {
                self.is_reading = false;
                self.is_shown = true;
                self.times += 1;
                self.found = Some(found);
            }
            ReviewMessage::Found(_, Err(e)) => {
                self.conn.access.forget();
                cx.request(ReviewRequest::Back(Some(format!("{e:#}"))));
            }
            ReviewMessage::Saved(_, result) => self.saved(result, cx),
        }
    }
}

/// Opens a review in a part of the window.
pub(crate) fn open<T: Model>(
    mut review: Reviewing,
    wrap: fn(ReviewMessage) -> T::Message,
    cx: &mut Context<T>,
) -> Option<Reviewing> {
    cx.part(wrap, |_| unreachable!(), |inner| review.start(inner));
    Some(review)
}

/// Passes on a message to the review that is open, and returns what comes of it
/// for the part around it. The review is closed if that is something.
pub(crate) fn pass<T: Model>(
    open: &mut Option<Reviewing>,
    message: ReviewMessage,
    wrap: fn(ReviewMessage) -> T::Message,
    cx: &mut Context<T>,
) -> Option<ReviewRequest> {
    let review = open.as_mut().filter(|review| match &message {
        ReviewMessage::Found(number, _) | ReviewMessage::Saved(number, _) => {
            *number == review.number
        }
        _ => true,
    });
    let Some(review) = review else {
        // It was closed while it was saved.
        return match message {
            ReviewMessage::Saved(_, result) => {
                let (ok, text) = describe(&result);
                Some(ReviewRequest::Over(ok, text))
            }
            _ => None,
        };
    };
    let mut asked = None;
    // The requests are for the part around the review, not for the window.
    cx.part(
        wrap,
        |_| unreachable!(),
        |inner| {
            review.update(message, inner);
            asked = inner.take_requests().pop();
        },
    );
    if asked.is_some() {
        close(open, cx);
    }
    asked
}

/// Ends a review. A change that is being saved goes on.
pub(crate) fn close<T: Model>(open: &mut Option<Reviewing>, cx: &mut Context<T>) {
    if open.take().is_some() {
        cx.stop(WORK);
    }
}
