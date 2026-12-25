//! Asking before a cluster becomes read-only, and before it can be changed again.

use podscope_settings::locks::Lock;

pub const LABEL: &str = "Read-only";
/// For the sign beside the name of a cluster that is locked.
pub const SIGN_TIP: &str = "This cluster is read-only in Podscope";
pub const LOCK_LABEL: &str = "Make read-only…";
pub const ALLOW_LABEL: &str = "Allow changes…";
/// While the switch waits for a change that has begun.
pub const WAITING: &str = "Waiting until a change that is still running is done…";

/// The question before the lock of a cluster changes.
#[derive(Clone, Debug, PartialEq)]
pub struct LockDialog {
    /// The name of the cluster, as it is shown.
    pub name: String,
    /// The address of its API server.
    pub(crate) server: String,
    /// The names of other contexts for the same API server.
    pub(crate) others: Vec<String>,
    /// Whether it is to become read-only.
    pub(crate) locks: bool,
    /// How many shells would end.
    pub(crate) shells: usize,
    /// How many copies of files would stop.
    pub(crate) copies: usize,
    /// Why it is not known which clusters are read-only.
    pub(crate) unreadable: Option<String>,
    pub error: Option<String>,
    pub is_busy: bool,
}

impl LockDialog {
    pub fn title(&self) -> String {
        match self.locks {
            true => format!("Make {} read-only?", self.name),
            false => format!("Allow changes to {}?", self.name),
        }
    }

    pub fn text(&self) -> Vec<String> {
        let mut text = Vec::new();
        if let Some(problem) = &self.unreadable {
            text.push(format!(
                "Podscope cannot read which clusters are read-only, so all of them are until you decide. {problem}"
            ));
        }
        text.push(match self.locks {
            true => "Podscope then refuses to change this cluster, also with Helm and in shells, and copies no files. Looking, logs and port forwards still work.".into(),
            false => "Actions, shells and Helm can then change this cluster again.".into(),
        });
        if !self.others.is_empty() {
            let others = self.others.join(", ");
            text.push(format!(
                "These have the same API server, so it counts for them too: {others}"
            ));
        }
        match self.shells {
            0 => {}
            1 => text.push("This ends 1 open shell.".into()),
            count => text.push(format!("This ends {count} open shells.")),
        }
        match self.copies {
            0 => {}
            1 => text.push("This stops 1 copy of files.".into()),
            count => text.push(format!("This stops {count} copies of files.")),
        }
        text
    }

    /// The answers besides cancelling, the usual one last.
    pub fn answers(&self) -> &'static [(&'static str, Lock)] {
        match self.locks {
            true => &[("Make Read-Only", Lock::ReadOnly)],
            false => &[
                ("Always", Lock::Open),
                ("Until Podscope Closes", Lock::OpenForNow),
            ],
        }
    }
}
