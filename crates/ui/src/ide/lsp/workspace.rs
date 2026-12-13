//! Route only matching tabs to explicitly approved (workspace, server) pairs.
//! A peer keeps document state across tab switches. Only the active document
//! can own a request, popup or navigation result.
use super::*;

pub(super) const MAX_SERVERS: usize = 8;
// Keep room for requests and protocol replies in the bounded transport.
const UPDATES_PER_TICK: usize = 4;

pub(super) struct Tab<'a> {
    editor: &'a Entity<EditorView>,
    pub(super) path: &'a Path,
    pub(super) root: &'a Path,
    language: SyntaxLanguage,
    profile: Option<&'a ale_languages::extensions::Language>,
}

impl<'a> Tab<'a> {
    pub(super) fn new(
        editor: &'a Entity<EditorView>,
        path: Option<&'a Path>,
        workspace: Option<&'a Path>,
        extensions: &'a Extensions,
    ) -> Option<Self> {
        let path = path.filter(|p| p.is_absolute())?;
        let root = workspace
            .filter(|root| path.starts_with(root))
            .or_else(|| path.parent())?;
        let profile = extensions.profile(path);
        let language = if let Some(profile) = profile {
            SyntaxLanguage::from_id(&profile.grammar)?
        } else {
            SyntaxLanguage::from_extension(path.extension()?.to_str()?)?
        };
        Some(Self {
            editor,
            path,
            root,
            language,
            profile,
        })
    }
    pub(super) fn server(&self) -> Result<Server, String> {
        if let Some(profile) = self.profile {
            let tool = profile.server.clone().ok_or_else(|| {
                format!("{} provides syntax only. No server configured.", profile.id)
            })?;
            Ok(Server::Extension {
                id: profile.id.clone(),
                tool,
            })
        } else {
            Ok(Server::builtin(self.language))
        }
    }
    pub(super) fn matches(&self, client: &Client) -> bool {
        self.root == client.root
            && match (self.profile, &client.server) {
                (Some(profile), Server::Extension { id, tool }) => {
                    profile.id == *id && profile.server.as_ref() == Some(tool)
                }
                (None, server) => Server::builtin(self.language) == *server,
                _ => false,
            }
    }
    fn source(&self, cx: &Context<AppShell>) -> Source {
        stamp(self.editor, cx).source
    }
}

impl Client {
    fn synchronize(&mut self, tabs: &[Tab<'_>], cx: &Context<AppShell>) -> Result<bool, String> {
        if self.capabilities.is_none() {
            if self.started.elapsed() > Duration::from_secs(20) {
                return Err("Initialization timed out.".into());
            }
            return Ok(false);
        }
        let mut remaining = UPDATES_PER_TICK;
        self.catching_up = false;
        let stale = self
            .documents
            .keys()
            .filter(|path| !tabs.iter().any(|t| t.path == *path && t.matches(self)))
            .cloned()
            .collect::<Vec<_>>();
        for path in stale {
            // Reserve one send for edits to the active document so an
            // immediate request cannot use a stale active snapshot.
            if remaining == 1 {
                self.catching_up = true;
                break;
            }
            self.close_document(&path)?;
            remaining -= 1;
        }
        // The active tab goes first, followed by other changed buffers.
        for tab in tabs {
            if !tab.matches(self) {
                continue;
            }
            let key = tab.source(cx);
            if self
                .documents
                .get(tab.path)
                .is_some_and(|d| d.source == Some(key))
            {
                continue;
            }
            if remaining == 0 {
                self.catching_up = true;
                break;
            }
            self.update_document(
                tab.path,
                tab.language,
                tab.editor.read(cx).snapshot(),
                Some(key),
            )?;
            remaining -= 1;
        }
        Ok(remaining != UPDATES_PER_TICK)
    }
    fn background_tick(
        &mut self,
        tabs: &[Tab<'_>],
        cx: &Context<AppShell>,
    ) -> Result<bool, String> {
        let mut changed = self.synchronize(tabs, cx)?;
        // Respond to configuration requests, process diagnostics and detect
        // disconnected peers even if no tab for this server has focus.
        for _ in 0..8 {
            let Some(msg) = self.peer.next()? else { break };
            self.handle(msg)?;
            changed = true;
        }
        Ok(changed)
    }
}

impl Language {
    pub(in crate::ide) fn shutdown(&mut self) -> impl FnOnce() + Send + 'static {
        let mut clients = std::mem::take(&mut self.background);
        clients.extend(self.client.take());
        for client in &mut clients {
            client.peer.wait_on_drop();
        }
        move || drop(clients)
    }

    pub(in crate::ide) fn stop(&mut self, message: String) {
        self.client = None;
        self.pending_auto = None;
        self.popup = None;
        self.message = message;
    }

    pub(in crate::ide) fn running(&self) -> bool {
        self.client.is_some() || !self.background.is_empty()
    }

    pub(super) fn can_start(&self, tab: &Tab<'_>) -> bool {
        self.background.len() + usize::from(self.client.is_some()) < MAX_SERVERS
            || self
                .client
                .iter()
                .chain(&self.background)
                .any(|c| tab.matches(c))
    }

    fn deactivate(&mut self) {
        self.popup = None;
        self.pending_auto = None;
        if let Some(mut c) = self.client.take() {
            c.focus(None);
            self.background.push(c);
        }
    }

    pub(super) fn install(&mut self, client: Client) {
        self.deactivate();
        self.background
            .retain(|c| c.root != client.root || c.server != client.server);
        self.client = Some(client);
        self.message.clear();
    }

    fn sync(
        &mut self,
        active: Option<&Path>,
        tabs: &[Tab<'_>],
        cx: &Context<AppShell>,
    ) -> Result<bool, String> {
        let tab = tabs.first().filter(|t| Some(t.path) == active);
        let mut changed = false;
        if let Some(client) = &self.client
            && !tab.is_some_and(|t| t.matches(client))
        {
            self.deactivate();
            changed = true;
        }
        if self.client.is_none()
            && let Some(index) = self
                .background
                .iter()
                .position(|c| tab.is_some_and(|t| t.matches(c)))
        {
            self.client = Some(self.background.remove(index));
            self.message.clear();
            changed = true;
        }
        self.background
            .retain_mut(|c| match c.background_tick(tabs, cx) {
                Ok(change) => {
                    changed |= change;
                    true
                }
                Err(error) => {
                    self.message = format!("{} stopped · {error}", c.name);
                    changed = true;
                    false
                }
            });
        let (Some(client), Some(tab)) = (&mut self.client, tab) else {
            return Ok(changed);
        };
        if client.focus(active) {
            self.pending_auto = None;
            self.popup = None;
            changed = true;
        }
        let previous = client.document().and_then(|doc| doc.source);
        changed |= client.synchronize(tabs, cx)?;
        let Some(doc) = client.document() else {
            return Ok(changed);
        };
        if previous != doc.source {
            let view = tab.editor.read(cx);
            let stamp = stamp(tab.editor, cx);
            self.pending_auto = if previous.is_some_and(|old| {
                old.editor == stamp.source.editor && old.epoch == stamp.source.epoch
            }) && view.cursor_count() == 1
                && view.selection().range().is_empty()
                && suggest_after(&doc.snapshot, stamp.caret)
            {
                Some((Instant::now(), stamp))
            } else {
                None
            };
        }
        Ok(changed)
    }
}

impl AppShell {
    pub(super) fn active_language_tab(&self) -> Option<Tab<'_>> {
        Tab::new(
            &self.editor,
            self.path.as_deref(),
            self.explorer_tree.root.as_deref(),
            &self.extensions,
        )
    }

    pub(super) fn sync_language(&mut self, cx: &Context<Self>) -> Result<bool, String> {
        if !self.ide.language.running() {
            return Ok(false);
        }
        let workspace = self.explorer_tree.root.as_deref();
        let tabs = std::iter::once((&self.editor, self.path.as_deref()))
            .chain(
                self.documents
                    .iter()
                    .map(|d| (&d.editor, d.path.as_deref())),
            )
            .filter_map(|(editor, path)| Tab::new(editor, path, workspace, &self.extensions))
            .filter(|tab| tab.editor.read(cx).len_bytes() <= MAX_SOURCE)
            .collect::<Vec<_>>();
        let active = if self.systems_active {
            None
        } else {
            self.path.as_deref()
        };
        self.ide.language.sync(active, &tabs, cx)
    }

    pub(super) fn current_lsp_document(&self, cx: &Context<Self>) -> Option<&Document> {
        let client = self.ide.language.client.as_ref()?;
        let doc = client.document()?;
        let tab = self.active_language_tab()?;
        (!self.systems_active
            && tab.matches(client)
            && client.active.as_deref() == Some(tab.path)
            && doc.source == Some(tab.source(cx)))
        .then_some(doc)
    }
}
