use super::{tests::until, *};
use ale_editor_core::EditorBuffer;
use gpui::TestAppContext;

fn diagnostic(uri: &Url, version: u64) -> Value {
    json!({"method":"textDocument/publishDiagnostics","params":{
        "uri":uri.as_str(),"version":version,
        "diagnostics":[{"severity":1,"message":"unresolved",
            "range":{"start":{"line":0,"character":0},"end":{"line":0,"character":1}}}]
    }})
}

fn ready(root: &Path, server: Server) -> Client {
    let mut client = Client::start(root.to_owned(), server).unwrap();
    until(&mut client, |c| c.capabilities.is_some());
    client
}

#[gpui::test]
#[ignore = "requires clangd and vscode-json-language-server"]
fn switching_servers_preserves_open_unsaved_tabs_and_excludes_foreign_roots(
    cx: &mut TestAppContext,
) {
    let dir = crate::persistence::fixture();
    let outside = crate::persistence::fixture();
    let root = dir.path();
    let header = root.join("declarations.h");
    let code = root.join("main.c");
    let data = root.join("settings.json");
    let foreign = outside.path().join("foreign.c");
    for (path, text) in [
        (&header, "int original(void);"),
        (&code, "int main(void) { return 0; }"),
        (&data, r#"{"old":true}"#),
        (&foreign, "int foreign;"),
    ] {
        std::fs::write(path, text).unwrap();
    }
    let c = ready(root, Server::Clangd);
    let json = ready(root, Server::Json);
    let c_started = c.started;
    let json_started = json.started;
    let (shell, cx) = cx.add_window_view(AppShell::new);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.explorer_tree.root = Some(root.into());
            for path in [&foreign, &header, &code] {
                s.open_document(persistence::load(path).unwrap(), None, window, cx);
            }
            s.editor
                .update(cx, |e, cx| e.replace_range(4..8, "unsaved", cx));
            s.ide.language.install(c);
            s.sync_language(cx).unwrap();
            let c = s.ide.language.client.as_mut().unwrap();
            assert_eq!(c.documents.len(), 2);
            assert!(c.documents.contains_key(&header));
            assert!(!c.documents.contains_key(&foreign));
            let version = c.documents[&code].version;
            c.ask(Feature::Hover, 4).unwrap();
            let late = c.seq;
            s.open_document(persistence::load(&data).unwrap(), None, window, cx);
            s.sync_language(cx).unwrap();
            assert!(s.ide.language.client.is_none());
            let parked = &mut s.ide.language.background[0];
            parked
                .handle(json!({"id":late,"result":{"contents":"stale hover"}}))
                .unwrap();
            assert!(parked.info.is_empty());
            s.ide.language.install(json);
            s.editor
                .update(cx, |e, cx| e.replace_range(2..5, "new_key", cx));
            s.sync_language(cx).unwrap();
            let current = s.ide.language.client.as_mut().unwrap();
            assert_eq!(current.documents.len(), 1);
            assert!(current.documents.contains_key(&data));
            current.ask(Feature::Outline, 0).unwrap();
            until(current, |c| c.request.is_none());
            assert!(current.results.iter().any(|r| r.label.contains("new_key")));

            s.open_document(persistence::load(&code).unwrap(), None, window, cx);
            s.sync_language(cx).unwrap();
            let current = s.ide.language.client.as_mut().unwrap();
            assert_eq!(current.started, c_started);
            assert_eq!(current.document().unwrap().version, version);
            current.ask(Feature::Outline, 0).unwrap();
            until(current, |c| c.request.is_none());
            assert!(current.results.iter().any(|r| r.label.contains("unsaved")));
            s.open_document(persistence::load(&data).unwrap(), None, window, cx);
            s.sync_language(cx).unwrap();
            let current = s.ide.language.client.as_ref().unwrap();
            assert_eq!(current.started, json_started);
            assert_eq!(s.editor.read(cx).text(), r#"{"new_key":true}"#);
            s.discard_active_document(window, cx);
            s.sync_language(cx).unwrap();
            assert!(
                s.ide
                    .language
                    .background
                    .iter()
                    .any(|c| c.server == Server::Json && c.documents.is_empty())
            );
            s.ide.reset_folder();
            assert!(!s.ide.language.running());
        })
    });
    assert_eq!(std::fs::read_to_string(data).unwrap(), r#"{"old":true}"#);
}

#[gpui::test]
#[ignore = "requires vscode-json-language-server"]
fn diagnostics_follow_document_versions_and_reload_identity(cx: &mut TestAppContext) {
    let dir = crate::persistence::fixture();
    let path = dir.path().join("main.json");
    let other = dir.path().join("other.json");
    for file in [&path, &other] {
        std::fs::write(file, "{}").unwrap();
    }
    let json = ready(dir.path(), Server::Json);
    let (shell, cx) = cx.add_window_view(AppShell::new);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            for file in [&other, &path] {
                s.open_document(persistence::load(file).unwrap(), None, window, cx);
            }
            s.ide.language.install(json);
            s.sync_language(cx).unwrap();
            let current = s.ide.language.client.as_mut().unwrap();
            let first = &current.documents[&path];
            let uri = first.uri.clone();
            let version = first.version;
            let other_doc = &current.documents[&other];
            current
                .handle(diagnostic(&other_doc.uri, other_doc.version))
                .unwrap();
            assert!(s.diagnostic_ranges(cx).is_empty());
            s.ide
                .language
                .client
                .as_mut()
                .unwrap()
                .handle(diagnostic(&uri, version))
                .unwrap();
            assert_eq!(s.diagnostic_ranges(cx), vec![0..1]);
            let rev = s.editor.read(cx).content_revision();
            s.editor
                .update(cx, |e, cx| e.load(EditorBuffer::with_text("[]"), cx));
            assert_eq!(s.editor.read(cx).content_revision(), rev);
            assert!(s.diagnostic_ranges(cx).is_empty());
            s.sync_language(cx).unwrap();
            let current = s.ide.language.client.as_mut().unwrap();
            assert!(current.documents[&path].version > version);
            current.handle(diagnostic(&uri, version)).unwrap();
            assert!(s.diagnostic_ranges(cx).is_empty());
            s.open_document(persistence::load(&other).unwrap(), None, window, cx);
            s.sync_language(cx).unwrap();
            assert_eq!(s.diagnostic_ranges(cx), vec![0..1]);
            s.discard_active_document(window, cx);
            s.sync_language(cx).unwrap();
            let current = s.ide.language.client.as_ref().unwrap();
            assert!(!current.documents.contains_key(&other));
            assert!(s.diagnostic_ranges(cx).is_empty());
        })
    });
}

#[gpui::test]
fn stale_offline_completions_cannot_edit_a_reloaded_buffer(cx: &mut TestAppContext) {
    let (shell, cx) = cx.add_window_view(AppShell::new);
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            for text in ["hello he", "other he"] {
                s.editor.update(cx, |e, cx| {
                    e.load(EditorBuffer::with_text(text), cx);
                    e.select_range(8..8, cx);
                });
                if text == "hello he" {
                    s.language_request(Feature::Complete, window, cx);
                    assert!(s.ide.language.popup.is_some());
                }
            }
            s.accept_completion(0, cx);
            assert_eq!(s.editor.read(cx).text(), "other he");
        })
    });
}
