//! Index-only source control. All libgit2 handles live on the worker.
use super::*;
use git2::{
    ApplyLocation, ApplyOptions, Delta, Diff, DiffFindOptions, DiffOptions, Patch, Repository,
};
use std::path::Path;

#[derive(Default)]
pub(super) struct Git {
    root: Option<PathBuf>,
    report: Report,
    busy: bool,
    split: bool,
    task: Option<std::sync::Arc<()>>,
    selected: usize,
    error: String,
}
#[derive(Default)]
struct Report {
    branch: String,
    files: Vec<std::sync::Arc<Change>>,
    limited: bool,
}
#[derive(Clone, PartialEq, Debug)]
struct Change {
    path: PathBuf,
    old: PathBuf,
    staged: bool,
    status: Delta,
    patch: Option<Vec<u8>>,
    hunks: Vec<Vec<String>>,
}

type Result<T> = std::result::Result<T, git2::Error>;

fn diff(repo: &Repository, staged: bool, reverse: bool) -> Result<Diff<'_>> {
    let mut options = DiffOptions::new();
    options
        .reverse(reverse)
        .max_size(512 * 1024)
        .ignore_submodules(true);
    let mut diff = if staged {
        let head = match repo.head() {
            Ok(reference) => Some(reference.peel_to_tree()?),
            Err(e) if e.code() == git2::ErrorCode::UnbornBranch => None,
            Err(e) => return Err(e),
        };
        repo.diff_tree_to_index(head.as_ref(), None, Some(&mut options))?
    } else {
        options
            .show_untracked_content(true)
            .recurse_untracked_dirs(true);
        repo.diff_index_to_workdir(None, Some(&mut options))?
    };
    if diff.deltas().len() <= 500 {
        diff.find_similar(Some(
            DiffFindOptions::new()
                .renames(true)
                .for_untracked(true)
                .exact_match_only(true),
        ))?;
    }
    Ok(diff)
}

fn change(diff: &Diff, index: usize, staged: bool) -> Result<Change> {
    let delta = diff.get_delta(index).unwrap();
    let mut file = Change {
        path: delta
            .new_file()
            .path()
            .ok_or_else(|| git2::Error::from_str("Missing diff path"))?
            .to_owned(),
        old: delta
            .old_file()
            .path()
            .ok_or_else(|| git2::Error::from_str("Missing diff path"))?
            .to_owned(),
        staged,
        status: delta.status(),
        patch: None,
        hunks: Vec::new(),
    };
    let Some(mut patch) = Patch::from_diff(diff, index)? else {
        return Ok(file);
    };
    if !matches!(
        file.status,
        Delta::Modified | Delta::Added | Delta::Deleted | Delta::Untracked | Delta::Renamed
    ) || patch.num_hunks() > 500
        || patch.size(true, true, true) > 1024 * 1024
        || (patch.num_hunks() == 0 && !matches!(file.status, Delta::Renamed))
        || [delta.new_file(), delta.old_file()]
            .iter()
            .any(|file| matches!(file.mode(), git2::FileMode::Link | git2::FileMode::Commit))
    {
        return Ok(file);
    }
    let mut lines = 0;
    for i in 0..patch.num_hunks() {
        let (header, count) = patch.hunk(i)?;
        lines += count;
        if lines > 5000 {
            file.hunks.clear();
            return Ok(file);
        }
        let mut hunk = vec![String::from_utf8_lossy(header.header()).trim_end().into()];
        for j in 0..count {
            let line = patch.line_in_hunk(i, j)?;
            hunk.push(format!(
                "{}{}",
                line.origin(),
                String::from_utf8_lossy(line.content()).trim_end_matches(['\r', '\n'])
            ));
        }
        file.hunks.push(hunk);
    }
    file.patch = Some(patch.to_buf()?.to_vec());
    Ok(file)
}

fn apply(repo: &Repository, expected: &Change, hunk: Option<usize>) -> Result<()> {
    let stale = || git2::Error::from_str("Git state changed. Refresh and review the diff again.");
    if repo.index()?.has_conflicts() {
        return Err(git2::Error::from_str("Resolve index conflicts first."));
    }
    let current = diff(repo, expected.staged, false)?;
    let i = current
        .deltas()
        .position(|d| d.new_file().path() == Some(&expected.path))
        .ok_or_else(stale)?;
    if &change(&current, i, expected.staged)? != expected || expected.patch.is_none() {
        return Err(stale());
    }
    if let Some(n) = hunk
        && (n >= expected.hunks.len()
            || expected.status != Delta::Modified
            || current.get_delta(i).unwrap().old_file().mode()
                != current.get_delta(i).unwrap().new_file().mode())
    {
        return Err(git2::Error::from_str(
            "Review this file as a whole, including its mode change.",
        ));
    }
    let patch = if expected.staged {
        let reverse = diff(repo, true, true)?;
        let i = reverse
            .deltas()
            .position(|d| {
                d.old_file().path() == Some(&expected.path)
                    && d.new_file().path() == Some(&expected.old)
            })
            .ok_or_else(stale)?;
        let file = change(&reverse, i, true)?;
        if file.hunks.len() != expected.hunks.len() {
            return Err(stale());
        }
        file.patch.ok_or_else(stale)?
    } else {
        expected.patch.clone().ok_or_else(stale)?
    };
    // Apply only this reviewed file. Never update the worktree.
    let single = Diff::from_buffer(&patch)?;
    if single.deltas().len() != 1 {
        return Err(stale());
    }
    let mut options = ApplyOptions::new();
    let mut index = 0;
    options.hunk_callback(move |_| {
        let selected = hunk.is_none_or(|n| n == index);
        index += 1;
        selected
    });
    repo.apply(&single, ApplyLocation::Index, Some(&mut options))
}

fn refresh(
    root: &Path,
    request: Option<(std::sync::Arc<Change>, Option<usize>)>,
) -> Result<Report> {
    let repo = Repository::open(root)?;
    if repo.is_bare() {
        return Err(git2::Error::from_str("Open a Git worktree."));
    }
    if let Some((file, hunk)) = request {
        apply(&repo, &file, hunk)?;
    }
    let mut report = Report {
        branch: repo
            .head()
            .ok()
            .and_then(|h| h.shorthand().map(String::from))
            .unwrap_or_else(|| "Unborn HEAD".into()),
        ..Default::default()
    };
    let mut bytes = 0;
    for staged in [false, true] {
        let d = diff(&repo, staged, false)?;
        for i in 0..d.deltas().len() {
            if report.files.len() >= 500 || bytes >= 4 * 1024 * 1024 {
                report.limited = true;
                break;
            }
            let file = change(&d, i, staged)?;
            bytes += file.patch.as_ref().map_or(0, Vec::len);
            report.files.push(std::sync::Arc::new(file));
        }
    }
    Ok(report)
}

impl AppShell {
    pub(crate) fn git_refresh(&mut self, cx: &mut Context<Self>) {
        self.run_git(None, cx);
    }
    fn run_git(
        &mut self,
        request: Option<(std::sync::Arc<Change>, Option<usize>)>,
        cx: &mut Context<Self>,
    ) {
        self.panel = Panel::Git;
        self.panels_visible = true;
        cx.notify();
        let state = &mut self.ide.git;
        if state.busy {
            return;
        }
        let Some(root) = self.explorer_tree.root.clone() else {
            state.error = "Open the repository root with File → Open Folder.".into();
            return;
        };
        if request.is_some() && state.root.as_ref() != Some(&root) {
            return;
        }
        let task = std::sync::Arc::new(());
        state.task = Some(task.clone());
        state.busy = true;
        state.error.clear();
        let path = root.clone();
        let work = cx
            .background_executor()
            .spawn(async move { refresh(&path, request).map_err(|e| e.message().to_owned()) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.ide.git;
                if !state
                    .task
                    .as_ref()
                    .is_some_and(|id| std::sync::Arc::ptr_eq(id, &task))
                {
                    return;
                }
                state.task = None;
                state.busy = false;
                if s.explorer_tree.root.as_ref() == Some(&root) {
                    state.root = Some(root);
                    match result {
                        Ok(report) => {
                            let current = state.report.files.get(state.selected);
                            state.selected = report
                                .files
                                .iter()
                                .position(|f| {
                                    current
                                        .is_some_and(|c| c.path == f.path && c.staged == f.staged)
                                })
                                .unwrap_or(0);
                            state.report = report;
                        }
                        Err(error) => {
                            state.error = error;
                            state.report = Report::default();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn git_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.ide.git;
        let report = &state.report;
        let current = state.root == self.explorer_tree.root;
        let status = if state.busy {
            "Reading Git index…".to_owned()
        } else if !state.error.is_empty() {
            state.error.clone()
        } else if !current || state.root.is_none() {
            "Open a repository folder and refresh.".into()
        } else {
            format!(
                "{}   ·   {} changes{}   ·   Disk and index only",
                report.branch,
                report.files.len(),
                if report.limited { " (partial)" } else { "" }
            )
        };
        let file = report
            .files
            .get(state.selected)
            .filter(|_| current && !state.busy);
        let mut toolbar = bar()
            .child(
                button("git-refresh", "Refresh")
                    .on_click(cx.listener(|s, _, _, cx| s.git_refresh(cx))),
            )
            .child(div().flex_1().truncate().child(status))
            .child(
                button(
                    "git-split",
                    if state.split {
                        "Unified"
                    } else {
                        "Side by side"
                    },
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.ide.git.split = !s.ide.git.split;
                    cx.notify();
                })),
            );
        let mut preview = div()
            .id(("git-patch", state.selected))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_scroll()
            .font_family("DejaVu Sans Mono");
        if let Some(file) = file {
            let path = file.path.clone();
            if let Some(root) = &state.root {
                let absolute = root.join(path);
                toolbar = toolbar.child(button("git-open", "Open").on_click(cx.listener(
                    move |s, _, w, cx| s.open_text_targets(vec![absolute.clone()], 1, 1, w, cx),
                )));
            }
            if file.patch.is_some() {
                let label = if file.staged { "Unstage" } else { "Stage" };
                let selected = file.clone();
                let whole = selected.clone();
                toolbar = toolbar.child(button("git-file", format!("{label} file")).on_click(
                    cx.listener(move |s, _, _, cx| s.run_git(Some((whole.clone(), None)), cx)),
                ));
                if file.status == Delta::Renamed {
                    preview =
                        preview.child(format!("{} → {}", file.old.display(), file.path.display()));
                }
                for (i, hunk) in file.hunks.iter().enumerate() {
                    let selected = selected.clone();
                    preview = preview.child(
                        bar()
                            .when(file.status == Delta::Modified, |b| {
                                b.child(button(("git-hunk", i), format!("{label} hunk")).on_click(
                                    cx.listener(move |s, _, _, cx| {
                                        s.run_git(Some((selected.clone(), Some(i))), cx)
                                    }),
                                ))
                            })
                            .child(hunk[0].clone()),
                    );
                    if state.split {
                        for (left, right) in split_lines(&hunk[1..]) {
                            let cell = |text: &str, highlight| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px_1()
                                    .whitespace_normal()
                                    .bg(rgb(if highlight {
                                        if text.starts_with('+') {
                                            0x193328
                                        } else {
                                            0x3a232e
                                        }
                                    } else {
                                        0x15191f
                                    }))
                                    .child(text.to_string())
                            };
                            preview = preview.child(
                                div()
                                    .flex()
                                    .w_full()
                                    .gap_1()
                                    .child(cell(left, left.starts_with('-')))
                                    .child(cell(right, right.starts_with('+'))),
                            );
                        }
                        continue;
                    }
                    for line in &hunk[1..] {
                        let color = match line.as_bytes().first() {
                            Some(b'+') => 0x9ece6a,
                            Some(b'-') => 0xf7768e,
                            _ => 0xb4bdce,
                        };
                        preview = preview.child(
                            div()
                                .whitespace_nowrap()
                                .text_color(rgb(color))
                                .child(line.clone()),
                        );
                    }
                }
            } else {
                preview = preview.child("Diff unavailable for this file type, size or conflict.");
            }
        }
        let mut files = div()
            .id("git-files")
            .w(px(260.))
            .h_full()
            .overflow_y_scroll();
        if current {
            for (i, f) in report.files.iter().enumerate() {
                files = files.child(
                    button(
                        ("git-change", i),
                        format!(
                            "{} · {:?}  {}",
                            if f.staged { "Staged" } else { "Worktree" },
                            f.status,
                            f.path.display()
                        ),
                    )
                    .w_full()
                    .truncate()
                    .when(state.selected == i, |v| v.bg(rgb(0x30436a)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.ide.git.selected = i;
                        cx.notify();
                    })),
                );
            }
        }
        pane()
            .child(toolbar)
            .child(div().flex().flex_1().min_h_0().child(files).child(preview))
    }
}
/// Align each contiguous edit block and keep surrounding context in sync.
fn split_lines(lines: &[String]) -> Vec<(&str, &str)> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let start = i;
        while i < lines.len() && lines[i].starts_with('-') {
            i += 1;
        }
        let pivot = i;
        while i < lines.len() && lines[i].starts_with('+') {
            i += 1;
        }
        if i == start {
            rows.push((lines[i].as_str(), lines[i].as_str()));
            i += 1;
            continue;
        }
        let before = &lines[start..pivot];
        let after = &lines[pivot..i];
        for j in 0..before.len().max(after.len()) {
            rows.push((
                before.get(j).map_or("", String::as_str),
                after.get(j).map_or("", String::as_str),
            ));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};
    fn git(dir: &Path, args: &[&str]) -> String {
        let result = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        String::from_utf8(result.stdout).unwrap()
    }
    #[test]
    fn split_pads_unequal_replacements() {
        let lines = ["-a", "-b", "+c", " same", "+new"].map(str::to_string);
        assert_eq!(
            split_lines(&lines),
            [("-a", "+c"), ("-b", ""), (" same", " same"), ("", "+new")]
        );
    }
    #[test]
    fn stage_reviewed_hunk_and_reverse_it_without_overwriting_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init"]);
        let path = root.join("hello world.c");
        let base = (0..30).map(|i| format!("line {i}\n")).collect::<String>();
        fs::write(&path, &base).unwrap();
        fs::write(root.join("old"), "move\n").unwrap();
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.org",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "initial",
            ],
        );
        git(root, &["mv", "old", "new"]);
        let changed = base
            .replace("line 0\n", "zero\n")
            .replace("line 29", "last");
        fs::write(&path, &changed).unwrap();
        fs::write(root.join("untracked"), "new file\n").unwrap();
        let report = refresh(root, None).unwrap();
        assert_eq!(report.files.len(), 3);
        assert!(
            report
                .files
                .iter()
                .any(|f| f.status == Delta::Renamed && f.staged)
        );
        let work = report
            .files
            .iter()
            .find(|f| f.status == Delta::Modified)
            .unwrap();
        assert_eq!(work.hunks.len(), 2);
        let report = refresh(root, Some((work.clone(), Some(1)))).unwrap();
        let staged = git(root, &["diff", "--cached"]);
        assert!(
            staged.contains("+last") && !staged.contains("+zero"),
            "{staged}"
        );
        assert!(refresh(root, Some((work.clone(), Some(0)))).is_err());
        let file = report
            .files
            .iter()
            .find(|f| f.status == Delta::Modified && f.staged)
            .unwrap();
        refresh(root, Some((file.clone(), Some(0)))).unwrap();
        assert!(!git(root, &["diff", "--cached"]).contains("+last"));
        assert_eq!(fs::read_to_string(&path).unwrap(), changed);
        let new = report
            .files
            .iter()
            .find(|f| f.path == Path::new("untracked"))
            .unwrap();
        refresh(root, Some((new.clone(), None))).unwrap();
        assert!(git(root, &["diff", "--cached"]).contains("+new file"));
        let rename = report
            .files
            .iter()
            .find(|f| f.status == Delta::Renamed)
            .unwrap();
        refresh(root, Some((rename.clone(), None))).unwrap();
        assert_eq!(fs::read_to_string(root.join("new")).unwrap(), "move\n");
        assert_eq!(git(root, &["show", ":old"]), "move\n");
        let report = refresh(root, None).unwrap();
        let work = report
            .files
            .iter()
            .find(|f| f.status == Delta::Modified)
            .unwrap();
        git(root, &["add", "hello world.c"]);
        assert!(refresh(root, Some((work.clone(), None))).is_err());
        assert_eq!(git(root, &["show", ":hello world.c"]), changed);
    }
}
