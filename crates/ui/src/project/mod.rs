//! A project job owns its folder and cancellation flag. Folder changes
//! invalidate callbacks, including late replies from the approval dialog.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

mod process;
mod runner;
mod view;

pub(crate) use runner::Action;
use runner::Report;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Output,
    Diagnostics,
    Tests,
    Failure,
}

#[derive(Default)]
pub(crate) struct Project {
    trusted: bool,
    approval: Option<Arc<()>>,
    job: Option<Arc<AtomicBool>>,
    pub(crate) last: Option<Arc<Report>>,
    pub(crate) failure: Option<Arc<Report>>,
    tab: Tab,
    next: usize,
    page: usize,
    message: String,
}

impl Drop for Project {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Project {
    pub(super) fn stop(&self) {
        if let Some(cancel) = &self.job {
            cancel.store(true, Ordering::Release);
        }
    }

    fn select(&mut self, tab: Tab) {
        self.tab = tab;
        self.page = 0;
    }

    fn complete(&mut self, job: &Arc<AtomicBool>, report: Report) -> bool {
        if !self
            .job
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, job))
        {
            return false;
        }
        self.job = None;
        if job.load(Ordering::Acquire) {
            self.message = "Cancelled. Previous results retained.".into();
            return true;
        }
        let report = Arc::new(report);
        self.message = report.summary.clone();
        if !report.success {
            self.failure = Some(report.clone());
        }
        self.select(if !report.diagnostics.is_empty() && !report.success {
            Tab::Diagnostics
        } else if !report.tests.is_empty() {
            Tab::Tests
        } else {
            Tab::Output
        });
        self.next = 0;
        self.last = Some(report);
        true
    }
}

impl AppShell {
    pub(super) fn request_project(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panels_visible = true;
        self.panel = Panel::Build;
        cx.notify();
        if self.project.approval.is_some() || self.project.job.is_some() {
            return;
        }
        let Some(root) = self.explorer_tree.root.clone() else {
            self.project.message = "Open a CMake folder first.".into();
            return;
        };
        if self.project.trusted {
            self.run_project(action, cx);
            return;
        }
        let token = Arc::new(());
        self.project.approval = Some(token.clone());
        let message = format!(
            "{}\n{} will use saved files. CMake and CTest can execute project code on your computer. \
             Only allow a trusted folder. This choice ends when you change folders or close the window.",
            root.display(),
            action.label()
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            "Allow builds and tests in this folder?",
            Some(&message),
            &[
                PromptButton::Cancel("Cancel".into()),
                PromptButton::Other("Allow and run".into()),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |s, cx| {
                if !s
                    .project
                    .approval
                    .as_ref()
                    .is_some_and(|a| Arc::ptr_eq(a, &token))
                {
                    return;
                }
                s.project.approval = None;
                if matches!(answer, Ok(1)) && s.explorer_tree.root.as_ref() == Some(&root) {
                    s.project.trusted = true;
                    s.run_project(action, cx);
                } else {
                    s.project.message = "No commands run.".into();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_project(&mut self, cx: &mut Context<Self>) {
        if self.project.job.is_some() {
            self.project.stop();
            self.project.message = "Cancelling…".into();
            cx.notify();
        }
    }

    pub(crate) fn run_project(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.project.job.is_some() {
            return;
        }
        if self.busy {
            self.project.message = "Wait for file operations to finish, then retry.".into();
            cx.notify();
            return;
        }
        let Some(root) = self.explorer_tree.root.clone() else {
            return;
        };
        self.panel = Panel::Build;
        self.panels_visible = true;
        let job = Arc::new(AtomicBool::new(false));
        self.project.job = Some(job.clone());
        self.project.message = format!("{} in progress…", action.label());
        let cancel = job.clone();
        let work = cx
            .background_executor()
            .spawn(async move { runner::execute(&root, &action, &cancel) });
        cx.spawn(async move |this, cx| {
            let report = work.await;
            let _ = this.update(cx, |s, cx| {
                if s.project.complete(&job, report) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn next_diagnostic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = Panel::Build;
        self.panels_visible = true;
        self.open_diagnostic(self.project.next, window, cx);
        cx.notify();
    }

    pub(crate) fn open_diagnostic(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.job.is_some() || self.busy {
            return;
        }
        let Some(report) = &self.project.last else {
            return;
        };
        let Some(hit) = report.diagnostics.get(index) else {
            return;
        };
        let (path, line, column) = (hit.path.clone(), hit.line, hit.column);
        self.project.next = (index + 1) % report.diagnostics.len();
        self.project.select(Tab::Diagnostics);
        self.project.page = index / view::PAGE;
        // Reuse the normal document lifecycle. An already open tab retains
        // its edit history and selection owner, including unsaved changes.
        self.open_text_targets(vec![path], line, column, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn obsolete_and_cancelled_jobs_cannot_publish_results() {
        let old = Arc::new(AtomicBool::new(false));
        let mut project = Project::default();
        project.job.replace(old.clone());
        drop(project);
        let mut project = Project::default();
        assert!(old.load(Ordering::Acquire));
        let job = Arc::new(AtomicBool::new(false));
        project.job.replace(job.clone());
        assert!(!project.complete(&old, Report::default()));
        assert!(project.job.is_some());
        project.stop();
        assert!(project.complete(&job, Report::default()));
        assert!(project.last.is_none());
        assert!(project.failure.is_none());
    }
}
