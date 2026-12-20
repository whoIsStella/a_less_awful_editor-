//! Exercise the same search, document, project and navigation handlers as the UI.
use super::*;
use crate::project::Action;
use gpui::{EntityInputHandler, TestAppContext, VisualTestContext};
use std::fs;

#[gpui::test]
#[ignore = "requires CMake, CTest and a C compiler"]
fn project_edit_build_diagnose_and_rerun(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project with spaces");
    fs::create_dir(&root).unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/project-workflow");
    for name in ["CMakeLists.txt", "main.c", "arithmetic.c", "arithmetic.h"] {
        fs::copy(fixture.join(name), root.join(name)).unwrap();
    }
    let source = root.join("arithmetic.c");
    let original = fs::read_to_string(&source).unwrap();
    let notes = root.join("notes.txt");
    fs::write(&notes, "private").unwrap();
    let (shell, cx) = cx.add_window_view(AppShell::new);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.select_folder(root.clone(), window, cx);
            s.open_document(persistence::load(&notes).unwrap(), None, window, cx);
        })
    });
    cx.simulate_keystrokes("ctrl-end");
    cx.simulate_input(" draft");
    let notes_editor = cx.update(|_, cx| shell.read(cx).editor.clone());
    let revision = cx.update(|_, cx| notes_editor.read(cx).content_revision());
    let check_notes = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let s = shell.read(cx);
            let editor = if s.path.as_ref() == Some(&notes) {
                &s.editor
            } else {
                &s.documents
                    .iter()
                    .find(|d| d.path.as_ref() == Some(&notes))
                    .unwrap()
                    .editor
            };
            assert_eq!(editor.entity_id(), notes_editor.entity_id());
            let view = editor.read(cx);
            assert_eq!(view.content_revision(), revision);
            assert_eq!(view.text(), "private draft");
            assert!(view.is_dirty());
        });
        assert_eq!(fs::read(&notes).unwrap(), b"private");
    };
    check_notes(cx);
    cx.update(|window, cx| shell.update(cx, |s, cx| s.show_workspace_search(window, cx)));
    cx.simulate_input("left + right");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let report = s.workspace_search.report.as_ref().unwrap();
            assert_eq!(report.total, 1);
            assert_eq!(report.matches[0].path, source);
            s.workspace_search.replacement.update(cx, |e, cx| {
                e.replace_text_in_range(None, "missing_sum", window, cx)
            });
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| shell.update(cx, |s, cx| s.preview_replacements(cx)));
    cx.run_until_parked();
    cx.update(|_, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.documents.is_empty());
            assert_eq!(s.path.as_ref(), Some(&notes));
            let preview = &s.workspace_search.preview;
            assert_eq!(preview.len(), 1);
            assert_eq!(preview[0].plan.path, source);
            assert_eq!(preview[0].snippets, ["- left + right\n+ missing_sum"]);
            assert_eq!(fs::read_to_string(&source).unwrap(), original);
            s.apply_replacements(cx);
        })
    });
    cx.run_until_parked();
    check_notes(cx);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.cancel_workspace_search();
            s.workspace_search.visible = false;
            s.next_document(window, cx);
            assert_eq!(s.path.as_ref(), Some(&source));
            assert!(s.editor.read(cx).is_dirty());
            assert_eq!(
                s.editor.read(cx).text(),
                original.replace("left + right", "missing_sum")
            );
            assert_eq!(fs::read_to_string(&source).unwrap(), original);
        })
    });
    let save_source = |cx: &mut VisualTestContext, expression: &str| {
        cx.dispatch_action(Save);
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            original.replace("left + right", expression)
        );
        check_notes(cx);
    };
    save_source(cx, "missing_sum");
    // Start elsewhere so navigation must activate the matching source tab.
    cx.dispatch_action(NextDocument);
    cx.update(|_, cx| assert_eq!(shell.read(cx).path.as_ref(), Some(&notes)));
    let run = |cx: &mut VisualTestContext, action| {
        cx.update(|_, cx| shell.update(cx, |s, cx| s.run_project(action, cx)));
        cx.run_until_parked();
        check_notes(cx);
    };
    assert!(!root.join("build").exists());
    cx.dispatch_action(BuildProject);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(!root.join("build").exists());
    check_notes(cx);
    cx.dispatch_action(BuildProject);
    cx.simulate_prompt_answer("Allow and run");
    cx.run_until_parked();
    check_notes(cx);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let report = s.project.last.as_ref().unwrap();
            assert!(!report.success, "{}", report.log);
            let index = report
                .diagnostics
                .iter()
                .position(|d| d.path == source && (d.line, d.column) == (4, 12))
                .unwrap_or_else(|| panic!("Missing source location: {}", report.log));
            s.open_diagnostic(index, window, cx);
        })
    });
    cx.run_until_parked();
    check_notes(cx);
    cx.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.path.as_ref(), Some(&source));
        let cursor = s.editor.read(cx).cursor();
        assert_eq!((cursor.line, cursor.column), (3, 11));
    });
    // Repair the syntax first, then use the real test failure to drive a single rerun.
    let replace = |cx: &mut VisualTestContext, before: &str, after: &str| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.path.as_ref(), Some(&source));
                s.editor.update(cx, |e, cx| {
                    let start = e.text().find(before).unwrap();
                    e.replace_text_in_range(Some(start..start + before.len()), after, window, cx);
                });
            })
        });
        save_source(cx, after);
    };
    replace(cx, "missing_sum", "left - right");
    run(cx, Action::TestAll);
    let failed_log = cx.update(|_, cx| {
        let report = shell.read(cx).project.last.as_ref().unwrap();
        assert!(!report.success, "{}", report.log);
        assert_eq!(report.tests.len(), 2);
        assert!(report.failed.contains("arithmetic"), "{}", report.log);
        assert!(!report.failed.contains("arithmetic_extra"));
        assert!(report.tests.iter().any(|name| name == "arithmetic"));
        assert!(report.tests.iter().any(|name| name == "arithmetic_extra"));
        assert!(report.log.contains("arithmetic FAIL"), "{}", report.log);
        assert!(
            report.log.contains("arithmetic_extra PASS"),
            "{}",
            report.log
        );
        report.log.clone()
    });
    replace(cx, "left - right", "left + right");
    run(cx, Action::Test("arithmetic".into()));
    cx.update(|_, cx| {
        let project = &shell.read(cx).project;
        let report = project.last.as_ref().unwrap();
        assert!(report.success, "{}", report.log);
        assert!(report.log.contains("arithmetic PASS"), "{}", report.log);
        assert!(
            !report.log.contains("arithmetic_extra PASS"),
            "{}",
            report.log
        );
        assert_eq!(project.failure.as_ref().unwrap().log, failed_log);
    });
}
