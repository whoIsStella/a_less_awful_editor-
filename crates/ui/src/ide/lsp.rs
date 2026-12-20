//! Explicitly approved language servers. Each peer owns the versions, replies
//! and diagnostics for all matching open tabs in its approved workspace.
mod workspace;
#[cfg(test)]
mod workspace_tests;
use super::{
    peer::{Peer, executable},
    *,
};
use ale_editor_view::SyntaxLanguage;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::{
    ops::Range,
    path::Path,
    time::{Duration, Instant},
};
use url::Url;
use workspace::MAX_SERVERS;
const MAX_SOURCE: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Feature {
    Complete,
    Hover,
    Signature,
    Implementation,
    Definition,
    References,
    Outline,
    Rename,
}
impl Feature {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Complete => ("completion", "completionProvider"),
            Self::Hover => ("hover", "hoverProvider"),
            Self::Signature => ("signatureHelp", "signatureHelpProvider"),
            Self::Implementation => ("implementation", "implementationProvider"),
            Self::Definition => ("definition", "definitionProvider"),
            Self::Rename => ("rename", "renameProvider"),
            Self::Outline => ("documentSymbol", "documentSymbolProvider"),
            Self::References => ("references", "referencesProvider"),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Source {
    editor: gpui::EntityId,
    epoch: u64,
    revision: u64,
}
#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    source: Source,
    caret: usize,
}
#[derive(Clone, Debug)]
struct Choice {
    label: String,
    range: Range<usize>,
    text: String,
}
#[derive(Clone)]
struct Location {
    label: String,
    path: PathBuf,
    line: usize,
    column: usize,
}
struct Popup {
    stamp: Stamp,
    choices: Vec<Choice>,
    selected: usize,
}
#[derive(Default)]
pub(super) struct Language {
    pub(super) client: Option<Client>,
    background: Vec<Client>,
    message: String,
    popup: Option<Popup>,
    pending_auto: Option<(Instant, Stamp)>,
}
pub(super) struct Client {
    peer: Peer,
    root: PathBuf,
    server: Server,
    program: PathBuf,
    name: String,
    capabilities: Option<Value>,
    documents: BTreeMap<PathBuf, Document>,
    active: Option<PathBuf>,
    catching_up: bool,
    version: u64,
    seq: u64,
    request: Option<(u64, Feature, usize, Instant)>,
    started: Instant,
    naming: Option<(String, String)>,
    rename: Option<Rename>,
    results: Vec<Location>,
    info: String,
}
struct Document {
    uri: Url,
    snapshot: TextSnapshot,
    version: u64,
    source: Option<Source>,
    diagnostics: Vec<(Range<usize>, String)>,
}
impl Document {
    fn position(&self, offset: usize) -> Option<Value> {
        let (line, character) = self.snapshot.utf16_point(offset)?;
        Some(json!({"line":line,"character":character}))
    }
    fn offset(&self, pos: &Value) -> Option<usize> {
        self.snapshot.utf16_offset(
            usize::try_from(pos["line"].as_u64()?).ok()?,
            usize::try_from(pos["character"].as_u64()?).ok()?,
        )
    }
    fn range(&self, r: &Value) -> Option<Range<usize>> {
        let a = self.offset(&r["start"])?;
        let b = self.offset(&r["end"])?;
        (a <= b).then_some(a..b)
    }
}

fn outline(symbols: &Value, doc: &Url, depth: usize, results: &mut Vec<Location>) {
    if depth > 16 {
        return;
    }
    for symbol in symbols.as_array().into_iter().flatten() {
        if results.len() >= 250 {
            return;
        }
        let location = &symbol["location"];
        let range = symbol
            .get("selectionRange")
            .or_else(|| symbol.get("range"))
            .unwrap_or(&location["range"]);
        if let Some(name) = symbol["name"].as_str()
            && let Some(line) = range["start"]["line"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok()?.checked_add(1))
            && let Some(column) = range["start"]["character"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok()?.checked_add(1))
            && let Ok(path) = doc.to_file_path()
            && (location["uri"].is_null() || location["uri"] == doc.as_str())
        {
            let indent = "  ".repeat(depth);
            results.push(Location {
                label: format!("{indent}{name}    ·    {line}:{column}"),
                path,
                line,
                column,
            });
        }
        outline(&symbol["children"], doc, depth + 1, results);
    }
}

/// Trigger on member and namespace access without allocating a long prefix
/// on every edit. Avoid numeric literals and range expressions.
fn suggest_after(snapshot: &TextSnapshot, caret: usize) -> bool {
    let prev = |n| caret.checked_sub(n).and_then(|pos| snapshot.char_at(pos));
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    match (prev(2), prev(1)) {
        (Some('-'), Some('>')) | (Some(':'), Some(':')) => true,
        (Some(c), Some('.')) => !c.is_ascii_digit() && (ident(c) || matches!(c, ')' | ']' | '?')),
        (Some(a), Some(b)) => ident(a) && ident(b),
        _ => false,
    }
}

fn signature_help(result: &Value) -> Option<String> {
    let items = result["signatures"].as_array()?;
    let index = result["activeSignature"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n < items.len())
        .unwrap_or(0);
    let signature = items.get(index)?;
    let label = signature["label"].as_str()?;
    if label.len() > 8192 {
        return None;
    }
    let mut text = if items.len() == 1 {
        label.to_owned()
    } else {
        format!("{} of {}  ·  {label}", index + 1, items.len())
    };
    let active = signature["activeParameter"]
        .as_u64()
        .or_else(|| result["activeParameter"].as_u64())
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    if let Some(param) = signature["parameters"]
        .as_array()
        .and_then(|params| params.get(active))
    {
        let name = &param["label"];
        // Parameter labels can be text or a pair of UTF-16 offsets within
        // the signature string. Never split a surrogate pair.
        let part = name.as_str().map(str::to_owned).or_else(|| {
            let start = usize::try_from(name[0].as_u64()?).ok()?;
            let end = usize::try_from(name[1].as_u64()?).ok()?;
            let units = label.encode_utf16().collect::<Vec<_>>();
            String::from_utf16(units.get(start..end)?).ok()
        });
        if let Some(part) = part {
            text.push_str(&format!(
                "\nArgument {}  ·  {}",
                active + 1,
                part.chars().take(512).collect::<String>()
            ));
        }
        let docs = &param["documentation"];
        if let Some(note) = docs.as_str().or_else(|| docs["value"].as_str()) {
            text.push('\n');
            text.extend(note.chars().take(1024));
        }
    }
    Some(text)
}

fn prefix(text: &str, caret: usize) -> (usize, String) {
    let bytes = text
        .char_indices()
        .nth(caret)
        .map(|x| x.0)
        .unwrap_or(text.len());
    let word = text[..bytes]
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    (caret.saturating_sub(word.chars().count()), word.into())
}

fn choices(doc: &Document, caret: usize, response: &Value) -> Vec<Choice> {
    let (start, word) = doc.snapshot.identifier_prefix(caret);
    let filter = word.to_lowercase();
    let mut choices = Vec::new();
    if let Some(items) = response.as_array().or_else(|| response["items"].as_array()) {
        for item in items.iter().take(1000) {
            if item["insertTextFormat"] == 2
                || item["additionalTextEdits"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
            {
                continue;
            }
            let Some(label) = item["label"].as_str() else {
                continue;
            };
            let edit = &item["textEdit"];
            let insertion = edit["newText"]
                .as_str()
                .or_else(|| item["insertText"].as_str())
                .unwrap_or(label);
            if insertion.len() > 8192 || insertion.contains('\0') || label.len() > 512 {
                continue;
            }
            if !label.to_lowercase().contains(&filter)
                && !insertion.to_lowercase().starts_with(&filter)
            {
                continue;
            }
            let range = if edit.is_null() {
                start..caret
            } else {
                let Some(range) = doc.range(edit.get("range").unwrap_or(&edit["insert"])) else {
                    continue;
                };
                if range.start > caret || range.end < caret {
                    continue;
                }
                range
            };
            choices.push(Choice {
                label: label.trim().into(),
                text: insertion.into(),
                range,
            });
            if choices.len() >= 80 {
                break;
            }
        }
    }
    choices
}
fn local(text: &str, caret: usize) -> Vec<Choice> {
    let (start, word) = prefix(text, caret);
    let mut words = std::collections::BTreeSet::new();
    for token in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if token.len() > word.len() && token.len() <= 128 && token.starts_with(&word) {
            words.insert(token);
            if words.len() == 80 {
                break;
            }
        }
    }
    words
        .into_iter()
        .map(|w| Choice {
            label: w.into(),
            text: w.into(),
            range: start..caret,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Server {
    Extension {
        id: String,
        tool: ale_languages::extensions::Server,
    },
    Clangd,
    RustAnalyzer,
    Pyright,
    TypeScript,
    Go,
    Json,
}

impl Server {
    fn builtin(language: SyntaxLanguage) -> Self {
        match language {
            SyntaxLanguage::C | SyntaxLanguage::Cpp => Self::Clangd,
            SyntaxLanguage::Rust => Self::RustAnalyzer,
            SyntaxLanguage::Python => Self::Pyright,
            SyntaxLanguage::JavaScript
            | SyntaxLanguage::Jsx
            | SyntaxLanguage::TypeScript
            | SyntaxLanguage::Tsx => Self::TypeScript,
            SyntaxLanguage::Go => Self::Go,
            SyntaxLanguage::Json => Self::Json,
        }
    }

    fn resolve(&self) -> Result<(PathBuf, Vec<String>), String> {
        let (key, name, args): (_, _, &[&str]) = match self {
            Self::Extension { tool, .. } => {
                if !tool.executable.is_absolute() || !tool.executable.is_file() {
                    return Err(format!(
                        "Missing extension server · {}",
                        tool.executable.display()
                    ));
                }
                return Ok((tool.executable.clone(), tool.args.clone()));
            }
            Self::Clangd => (
                "ALE_CLANGD",
                "clangd",
                &["--header-insertion=never", "--enable-config=false"],
            ),
            Self::RustAnalyzer => ("ALE_RUST_ANALYZER", "rust-analyzer", &[]),
            Self::Pyright => ("ALE_PYRIGHT", "pyright-langserver", &["--stdio"]),
            Self::TypeScript => (
                "ALE_TYPESCRIPT_SERVER",
                "typescript-language-server",
                &["--stdio"],
            ),
            Self::Go => ("ALE_GOPLS", "gopls", &[]),
            Self::Json => (
                "ALE_JSON_SERVER",
                "vscode-json-language-server",
                &["--stdio"],
            ),
        };
        // npm creates shell shims on Windows. Invoke the reviewed JavaScript
        // entry point directly with Node, so no arguments pass through cmd.exe.
        if matches!(self, Self::Pyright | Self::TypeScript | Self::Json)
            && let Some(server) = std::env::var_os(key).map(PathBuf::from)
        {
            let ext = server.extension().and_then(|s| s.to_str());
            if matches!(ext, Some("js" | "mjs" | "cjs"))
                || (ext.is_none() && (cfg!(windows) || std::env::var_os("ALE_NODE").is_some()))
            {
                if !server.is_absolute() || !server.is_file() {
                    return Err(format!("Set {key} to an absolute Node server entry point."));
                }
                let path = server.to_str().ok_or("Invalid Node server path.")?;
                return Ok((
                    executable("ALE_NODE", "node")?,
                    vec![path.into(), "--stdio".into()],
                ));
            }
        }
        let program = executable(key, name)?;
        if *self == Server::RustAnalyzer
            && let Ok(target) = program.canonicalize()
            && target.file_stem().is_some_and(|n| n == "rustup")
        {
            return Err("Set ALE_RUST_ANALYZER to the absolute path from rustup which rust-analyzer (install the component first).".into());
        }
        Ok((program, args.iter().map(|s| s.to_string()).collect()))
    }
}

impl Client {
    #[cfg(test)]
    fn start(root: PathBuf, server: Server) -> Result<Self, String> {
        let (program, args) = server.resolve()?;
        Self::connect(root, server, program, args)
    }
    fn connect(
        root: PathBuf,
        server: Server,
        program: PathBuf,
        args: Vec<String>,
    ) -> Result<Self, String> {
        persistence::checked_path(&root)?;
        let uri = Url::from_directory_path(&root).map_err(|_| "Invalid workspace path")?;
        let peer = if matches!(server, Server::Extension { .. }) {
            Peer::start_extension(program.clone(), args, &root)?
        } else {
            Peer::start(program.clone(), args, &root)
        };
        peer.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "processId":std::process::id(),"rootUri":uri.as_str(),"workspaceFolders":[{"uri":uri.as_str(),"name":"workspace"}],
            "capabilities":{"general":{"positionEncodings":["utf-16"]},"textDocument":{"signatureHelp":{"signatureInformation":{"parameterInformation":{"labelOffsetSupport":true},"activeParameterSupport":true}},"documentSymbol":{"hierarchicalDocumentSymbolSupport":true},"publishDiagnostics":{"versionSupport":true},"completion":{"completionItem":{"snippetSupport":false}}}}
        }}))?;
        Ok(Self {
            peer,
            root,
            server,
            name: program
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            program,
            capabilities: None,
            documents: BTreeMap::new(),
            active: None,
            catching_up: false,
            version: 0,
            seq: 1,
            request: None,
            started: Instant::now(),
            naming: None,
            rename: None,
            results: vec![],
            info: "Initializing…".into(),
        })
    }
    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.peer
            .send(json!({"jsonrpc":"2.0","method":method,"params":params}))
    }
    fn close_document(&mut self, path: &Path) -> Result<(), String> {
        if let Some(doc) = self.documents.remove(path) {
            self.notify(
                "textDocument/didClose",
                json!({"textDocument":{"uri":doc.uri.as_str()}}),
            )?;
        }
        if self.active.as_deref() == Some(path) {
            self.focus(None);
        }
        Ok(())
    }
    fn close(&mut self) -> Result<(), String> {
        while let Some(path) = self.documents.keys().next().cloned() {
            self.close_document(&path)?;
        }
        Ok(())
    }
    fn invalidate(&mut self) {
        self.naming = None;
        self.rename = None;
        self.results.clear();
        self.info.clear();
        self.request = None;
    }
    fn focus(&mut self, path: Option<&Path>) -> bool {
        if self.active.as_deref() == path {
            return false;
        }
        self.active = path.map(Path::to_owned);
        self.invalidate();
        true
    }
    fn document(&self) -> Option<&Document> {
        self.documents.get(self.active.as_deref()?)
    }
    #[cfg(test)]
    fn sync(
        &mut self,
        path: &Path,
        language: SyntaxLanguage,
        snapshot: TextSnapshot,
    ) -> Result<(), String> {
        self.focus(Some(path));
        self.update_document(path, language, snapshot, None)
    }
    fn update_document(
        &mut self,
        path: &Path,
        language: SyntaxLanguage,
        snapshot: TextSnapshot,
        source: Option<Source>,
    ) -> Result<(), String> {
        if !path.starts_with(&self.root) {
            return Err("Document is outside the approved server workspace.".into());
        }
        if !self.documents.contains_key(path) {
            persistence::checked_path(path)?;
        }
        let mut bytes = Vec::new();
        snapshot.write_to(&mut bytes).map_err(|e| e.to_string())?;
        let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
        let uri = Url::from_file_path(path).map_err(|_| "Invalid document path")?;
        self.version += 1;
        if self.active.as_deref() == Some(path) {
            self.invalidate();
        }
        let id = json!({"uri":uri.as_str(),"version":self.version});
        if let Some(old) = self.documents.get(path) {
            let mut change = json!({"text":text});
            let sync = &self
                .capabilities
                .as_ref()
                .ok_or("Server is initializing.")?["textDocumentSync"];
            if sync == 2 || sync["change"] == 2 {
                change["range"] = json!({"start":{"line":0,"character":0},"end":old.position(old.snapshot.end_offset())});
            }
            self.notify(
                "textDocument/didChange",
                json!({"textDocument":id,"contentChanges":[change]}),
            )?;
        } else {
            let lang = match &self.server {
                Server::Extension { id, .. } => id.as_str(),
                _ => language.id(),
            };
            self.notify("textDocument/didOpen",json!({"textDocument":{"uri":uri.as_str(),"languageId":lang,"version":self.version,"text":text}}))?;
        }
        self.documents.insert(
            path.to_owned(),
            Document {
                uri,
                snapshot,
                version: self.version,
                source,
                diagnostics: vec![],
            },
        );
        Ok(())
    }
    fn ask(&mut self, feature: Feature, caret: usize) -> Result<(), String> {
        let (name, cap) = feature.names();
        let caps = self
            .capabilities
            .as_ref()
            .ok_or("Server is initializing.")?;
        if caps[cap].is_null() || caps[cap] == false {
            return Err(format!("{} does not support {name}.", self.name));
        }
        if self.catching_up && feature == Feature::Rename {
            return Err(
                "Waiting for open documents to finish synchronizing. Try again shortly.".into(),
            );
        }
        let doc = self
            .document()
            .ok_or("Open a matching source file inside the server workspace.")?;
        let mut params = json!({"textDocument":{"uri":doc.uri.as_str()},"position":doc.position(caret).ok_or("Invalid cursor")?});
        if feature == Feature::Rename {
            params["newName"] = json!(self.naming.as_ref().ok_or("Enter the new name first.")?.1);
        }
        if feature == Feature::Outline {
            params = json!({"textDocument":{"uri":doc.uri.as_str()}});
        }
        if feature == Feature::References {
            params["context"] = json!({"includeDeclaration":true});
        }
        if let Some((id, _, _, _)) = self.request.take() {
            self.notify("$/cancelRequest", json!({"id":id}))?;
        }
        self.seq += 1;
        self.peer.send(json!({"jsonrpc":"2.0","id":self.seq,"method":format!("textDocument/{name}"),"params":params}))?;
        self.request = Some((self.seq, feature, caret, Instant::now()));
        self.info = format!("Requesting {name}…");
        self.results.clear();
        Ok(())
    }

    fn handle(&mut self, msg: Value) -> Result<Option<(usize, Vec<Choice>)>, String> {
        let params = &msg["params"];
        if let Some(method) = msg["method"].as_str() {
            if !msg["id"].is_null() {
                let id = &msg["id"];
                let reply = if method == "workspace/configuration" {
                    json!({"jsonrpc":"2.0","id":id,"result":vec![Value::Null;params["items"].as_array().map_or(0,Vec::len).min(256)]})
                } else {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported client request"}})
                };
                self.peer.send(reply)?;
            } else if method == "textDocument/publishDiagnostics"
                && let Some(uri) = params["uri"].as_str()
                && let Some(path) = Url::parse(uri).ok().and_then(|url| url.to_file_path().ok())
                && let Some(doc) = self.documents.get_mut(&path)
                && (params["version"].is_null() || params["version"] == doc.version)
            {
                doc.diagnostics = params["diagnostics"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(100)
                    .filter_map(|d| {
                        let range = doc.range(&d["range"])?;
                        let kind = match d["severity"].as_u64() {
                            Some(1) => "Error",
                            Some(2) => "Warning",
                            _ => "Note",
                        };
                        Some((
                            range,
                            format!(
                                "{kind}  ·  {}:{}  {}",
                                d["range"]["start"]["line"].as_u64()?.checked_add(1)?,
                                d["range"]["start"]["character"].as_u64()?.checked_add(1)?,
                                d["message"]
                                    .as_str()?
                                    .chars()
                                    .take(2048)
                                    .collect::<String>()
                            ),
                        ))
                    })
                    .collect();
            }
            return Ok(None);
        }
        let result = &msg["result"];
        if msg["id"] == 1 {
            let caps = &result["capabilities"];
            if !caps.is_object()
                || caps["positionEncoding"]
                    .as_str()
                    .is_some_and(|s| s != "utf-16")
            {
                return Err(format!("Initialization failed: {}", msg["error"]));
            }
            if let Some(version) = result["serverInfo"]["version"].as_str() {
                self.name.push(' ');
                self.name.extend(version.chars().take(45));
            }
            self.capabilities = Some(caps.clone());
            self.notify("initialized", json!({}))?;
            self.info.clear();
        } else if let Some((id, feature, caret, _)) = self.request
            && msg["id"] == id
        {
            self.request = None;
            let Some(doc) = self
                .active
                .as_ref()
                .and_then(|path| self.documents.get(path))
            else {
                return Ok(None);
            };
            if let Some(error) = msg["error"]["message"].as_str() {
                self.info = error.into();
                return Ok(None);
            }
            match feature {
                Feature::Complete => {
                    let rows = choices(doc, caret, result);
                    self.info = if rows.is_empty() {
                        "No matching completions.".into()
                    } else {
                        String::new()
                    };
                    return Ok(Some((caret, rows)));
                }
                Feature::Signature => {
                    self.info = signature_help(result)
                        .unwrap_or_else(|| "No signature at this location.".into());
                }
                Feature::Hover => {
                    let content = &result["contents"];
                    self.info = content
                        .as_str()
                        .or_else(|| content["value"].as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if content.is_null() {
                                "No hover information.".into()
                            } else {
                                content.to_string()
                            }
                        });
                }
                Feature::Rename => {
                    if result.is_null() {
                        self.naming = None;
                        self.info = "No rename available here. If the project is indexing, try again when it finishes.".into();
                        return Ok(None);
                    }
                    if let Some((before, after)) = self.naming.take() {
                        self.rename = Some(Rename {
                            root: self.root.clone(),
                            source: doc.uri.to_file_path().map_err(|_| "Invalid source path")?,
                            source_start: caret,
                            versions: self
                                .documents
                                .iter()
                                .map(|(p, d)| (p.clone(), d.version))
                                .collect(),
                            before,
                            after,
                            edit: result.clone(),
                        });
                    }
                    self.info.clear();
                }
                Feature::Outline => {
                    self.results.clear();
                    outline(result, &doc.uri, 0, &mut self.results);
                    self.info = format!("{} document symbols (up to 250)", self.results.len());
                }
                Feature::References | Feature::Definition | Feature::Implementation => {
                    self.results = result
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or(std::slice::from_ref(result))
                        .iter()
                        .take(150)
                        .filter_map(|l| {
                            let uri = l.get("uri").unwrap_or(&l["targetUri"]);
                            let path = Url::parse(uri.as_str()?).ok()?.to_file_path().ok()?;
                            let pos =
                                &l.get("range").unwrap_or(&l["targetSelectionRange"])["start"];
                            let line = usize::try_from(pos["line"].as_u64()?)
                                .ok()?
                                .checked_add(1)?;
                            let column = usize::try_from(pos["character"].as_u64()?)
                                .ok()?
                                .checked_add(1)?;
                            Some(Location {
                                label: format!("{}:{line}:{column}", path.display()),
                                path,
                                line,
                                column,
                            })
                        })
                        .collect();
                    self.info = format!("{} locations", self.results.len());
                }
            }
        }
        Ok(None)
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.close();
        let _ = self
            .peer
            .send(json!({"jsonrpc":"2.0","method":"shutdown","id":self.seq+1,"params":null}));
        let _ = self.notify("exit", Value::Null);
    }
}

fn stamp(editor: &Entity<EditorView>, cx: &Context<AppShell>) -> Stamp {
    let view = editor.read(cx);
    Stamp {
        source: Source {
            editor: editor.entity_id(),
            epoch: view.document_epoch(),
            revision: view.content_revision(),
        },
        caret: view.selection().head,
    }
}

impl AppShell {
    pub(super) fn take_rename(&mut self) -> Option<Rename> {
        self.ide.language.client.as_mut()?.rename.take()
    }
    pub(crate) fn request_rename(&mut self, after: String, cx: &mut Context<Self>) {
        self.panel = Panel::Language;
        self.panels_visible = true;
        let request = || -> Result<(), String> {
            let view = self.editor.read(cx);
            if self.busy
                || view.cursor_count() != 1
                || view.is_dirty()
                || self.documents.iter().any(|d| d.editor.read(cx).is_dirty())
            {
                return Err("Use one caret and save edits in all tabs before renaming.".into());
            }
            if !rename::identifier(&after) {
                return Err("Enter a valid identifier.".into());
            }
            let caret = view.selection().head;
            self.sync_language(cx)?;
            let state = &mut self.ide.language;
            state.pending_auto = None;
            let client = state
                .client
                .as_mut()
                .ok_or("Start a language server before renaming.")?;
            let doc = client
                .document()
                .ok_or("Wait for a matching language server.")?;
            let (start, mut before) = doc.snapshot.identifier_prefix(caret);
            before.extend(
                view.text()
                    .chars()
                    .skip(caret)
                    .take_while(|c| c.is_alphanumeric() || *c == '_'),
            );
            if !rename::identifier(&before) || before == after {
                return Err("Place the caret on a symbol and choose a different name.".into());
            }
            client.naming = Some((before, after));
            client.ask(Feature::Rename, start)
        };
        self.status = match request() {
            Ok(()) => {
                self.ide.language.message.clear();
                String::new()
            }
            Err(e) => e,
        };
        cx.notify();
    }
    pub(super) fn stop_extension_server(&mut self) {
        self.ide
            .language
            .background
            .retain(|c| !matches!(c.server, Server::Extension { .. }));
        if self
            .ide
            .language
            .client
            .as_ref()
            .is_some_and(|c| matches!(c.server, Server::Extension { .. }))
        {
            self.ide
                .language
                .stop("Extension settings changed. Start the server again.".into());
        }
    }

    pub(crate) fn start_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = Panel::Language;
        self.panels_visible = true;
        cx.notify();
        let Some(tab) = self.active_language_tab().filter(|_| !self.systems_active) else {
            self.ide.language.message = "Open a supported source file first.".into();
            return;
        };
        if self.editor.read(cx).len_bytes() > MAX_SOURCE {
            self.ide.language.message = "Open a source file up to 1 MiB to start a server.".into();
            return;
        }
        if !self.ide.language.can_start(&tab) {
            self.ide.language.message = format!(
                "Up to {MAX_SERVERS} servers can run per window. Stop one to start another."
            );
            return;
        }
        if let Err(error) = persistence::checked_path(tab.path) {
            self.ide.language.message = error;
            return;
        }
        let path = tab.path.to_owned();
        let root = tab.root.to_owned();
        let generation = self.extensions.generation;
        let server = match tab.server() {
            Ok(server) => server,
            Err(error) => {
                self.ide.language.message = error;
                return;
            }
        };
        let (program, args) = match server.resolve() {
            Ok(launch) => launch,
            Err(error) => {
                self.ide.language.message = error;
                return;
            }
        };
        let trust = if matches!(server, Server::Extension { .. }) {
            "The server runs in a sandbox with read-only access to this workspace and system runtime, and no network. If isolation is unavailable, launch fails. Only start trusted extension servers."
        } else {
            "It can run project build scripts or macros with your permissions. Only start a trusted server for trusted code."
        };
        let details = format!(
            "Run {} {} for {}? It receives all matching open files and unsaved edits in this folder. {trust}",
            program.display(),
            shell_words::join(&args),
            root.display()
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            "Start language server?",
            Some(&details),
            &[
                PromptButton::Cancel("Cancel".into()),
                PromptButton::Other("Start".into()),
            ],
            cx,
        );
        let folder = self.explorer_tree.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = this.update_in(cx, |s, window, cx| {
                    if s.explorer_tree.root != folder
                        || s.extensions.generation != generation
                        || s.systems_active
                        || s.path.as_ref() != Some(&path)
                        || !s
                            .active_language_tab()
                            .is_some_and(|tab| s.ide.language.can_start(&tab))
                    {
                        return;
                    }
                    match Client::connect(root, server, program, args) {
                        Ok(client) => {
                            s.ide.language.install(client);
                            s.start_polling(window, cx);
                        }
                        Err(error) => s.ide.language.message = error,
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(super) fn poll_language(
        &mut self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Result<bool, String> {
        let mut changed = self.sync_language(cx)?;
        let state = &mut self.ide.language;
        let Some(client) = &mut state.client else {
            return Ok(changed);
        };
        let current = stamp(&self.editor, cx);
        let focused =
            self.editor.read(cx).focus_handle(cx).is_focused(window) && !self.systems_active;
        if client.request.is_some_and(|(_, feature, caret, _)| {
            feature == Feature::Complete && (current.caret != caret || !focused)
        }) {
            client.request = None;
            client.info.clear();
            changed = true;
        }
        if let Some((at, origin)) = &state.pending_auto
            && at.elapsed() >= Duration::from_millis(220)
        {
            if focused && *origin == current && client.request.is_none() {
                let _ = client.ask(Feature::Complete, current.caret);
            }
            state.pending_auto = None;
        }
        if client
            .request
            .is_some_and(|(_, _, _, at)| at.elapsed() > Duration::from_secs(10))
        {
            client.request = None;
            client.info = "Request timed out. Retry or restart the server.".into();
            changed = true;
        }
        for _ in 0..12 {
            let Some(msg) = client.peer.next()? else {
                break;
            };
            if let Some((caret, choices)) = client.handle(msg)?
                && caret == current.caret
                && focused
                && !choices.is_empty()
                && self.editor.read(cx).cursor_count() == 1
            {
                state.popup = Some(Popup {
                    stamp: current.clone(),
                    choices,
                    selected: 0,
                });
            }
            changed = true;
        }
        Ok(changed)
    }
    pub(crate) fn language_request(
        &mut self,
        feature: Feature,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.systems_active {
            return;
        }
        let view = self.editor.read(cx);
        if view.cursor_count() != 1
            || view.len_bytes() > MAX_SOURCE
            || !view.selection().range().is_empty()
        {
            self.status = "Use one caret in a source file up to 1 MiB.".into();
            cx.notify();
            return;
        }
        let current = stamp(&self.editor, cx);
        view.focus_handle(cx).focus(window, cx);
        let sync = self.sync_language(cx);
        let state = &mut self.ide.language;
        state.popup = None;
        let result = sync.and_then(|_| {
            state.pending_auto = None;
            state
                .client
                .as_mut()
                .ok_or("Start a language server first.".to_owned())?
                .ask(feature, current.caret)
        });
        if feature != Feature::Complete {
            self.panel = Panel::Language;
            self.panels_visible = true;
        }
        if let Err(message) = result {
            if feature == Feature::Complete {
                let choices = local(&self.editor.read(cx).text(), current.caret);
                if !choices.is_empty() {
                    state.popup = Some(Popup {
                        stamp: current,
                        choices,
                        selected: 0,
                    });
                } else {
                    self.status = format!("No matching words. {message}");
                }
            } else {
                state.message = message;
            }
        } else {
            state.message.clear();
        }
        cx.notify();
    }
    pub(crate) fn diagnostic_ranges(&self, cx: &Context<Self>) -> Vec<Range<usize>> {
        self.current_lsp_document(cx)
            .map(|doc| doc.diagnostics.iter().map(|(r, _)| r.clone()).collect())
            .unwrap_or_default()
    }
    pub(crate) fn check_popup(&mut self, window: &Window, cx: &Context<Self>) {
        let state = &mut self.ide.language;
        if state.popup.as_ref().is_some_and(|p| {
            p.stamp != stamp(&self.editor, cx)
                || self.systems_active
                || !self.editor.read(cx).focus_handle(cx).is_focused(window)
                || self.editor.read(cx).cursor_count() != 1
                || !self.editor.read(cx).selection().range().is_empty()
        }) {
            state.popup = None;
        }
    }
    fn accept_completion(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(p) = self.ide.language.popup.take()
            && p.stamp == stamp(&self.editor, cx)
            && let Some(choice) = p.choices.get(index)
        {
            self.editor.update(cx, |view, cx| {
                view.replace_range(choice.range.clone(), &choice.text, cx)
            });
        }
        cx.notify();
    }
    pub(crate) fn completion_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.check_popup(window, cx);
        let modifiers = event.keystroke.modifiers;
        if modifiers.shift || modifiers.alt || modifiers.secondary(cx) {
            return;
        }
        if event.keystroke.key == "escape" {
            self.ide.language.pending_auto = None;
            if let Some(client) = &mut self.ide.language.client
                && client
                    .request
                    .is_some_and(|(_, f, _, _)| f == Feature::Complete)
            {
                client.request = None;
                client.info.clear();
            }
        }
        let Some(p) = &mut self.ide.language.popup else {
            return;
        };
        let n = p.choices.len();
        let i = p.selected;
        match event.keystroke.key.as_str() {
            "up" => p.selected = (i + n - 1) % n,
            "down" => p.selected = (i + 1) % n,
            "tab" | "enter" => self.accept_completion(i, cx),
            "escape" => self.ide.language.popup = None,
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }
    pub(crate) fn completion_popup(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(p) = &self.ide.language.popup else {
            return div();
        };
        let first = p
            .selected
            .saturating_sub(3)
            .min(p.choices.len().saturating_sub(7));
        let size = window.viewport_size();
        let (x, y) = self
            .editor
            .read(cx)
            .caret_origin()
            .unwrap_or((px(20.), px(52.)));
        let width = px(340.).min(size.width);
        let height = px(42. + p.choices.len().min(7) as f32 * 28.);
        let top = if y + height + px(24.) < size.height {
            y + px(23.)
        } else {
            (y - height).max(px(0.))
        };
        div()
            .absolute()
            .top(top)
            .left(x.min(size.width - width).max(px(0.)))
            .w(width)
            .p_2()
            .bg(rgb(0x1b2028))
            .border_1()
            .border_color(rgb(0x465064))
            .shadow_lg()
            .occlude()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xabb9cf))
                    .child(format!(
                        "Suggestions   {} / {}     Tab accept   Esc close",
                        p.selected + 1,
                        p.choices.len()
                    )),
            )
            .children(
                p.choices
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(7)
                    .map(|(i, c)| {
                        button(("choice", i), c.label.clone())
                            .truncate()
                            .when(i == p.selected, |v| v.bg(rgb(0x30436a)))
                            .on_click(cx.listener(move |s, _, _, cx| s.accept_completion(i, cx)))
                    }),
            )
    }
    pub(crate) fn language_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.ide.language;
        let client = state
            .client
            .as_ref()
            .filter(|c| self.active_language_tab().is_some_and(|t| t.matches(c)));
        let session = client.map(|c| c.started);
        let active = session.is_some();
        let mut toolbar = bar()
            .id("language-toolbar")
            .overflow_x_scroll()
            .child(
                button("lsp-start", if active { "Restart" } else { "Start server" })
                    .on_click(cx.listener(|s, _, w, cx| s.start_language(w, cx))),
            )
            .when(active, |b| {
                b.child(
                    button("lsp-stop", "Stop").on_click(cx.listener(move |s, _, _, cx| {
                        if s.ide.language.client.as_ref().map(|c| c.started) == session {
                            s.ide.language.stop("Server stopped.".into());
                            cx.notify();
                        }
                    })),
                )
            });
        if !state.background.is_empty() {
            toolbar = toolbar.child(button("lsp-stop-all", "Stop all").on_click(cx.listener(
                |s, _, _, cx| {
                    s.ide.language.background.clear();
                    s.ide.language.stop("All servers stopped.".into());
                    cx.notify();
                },
            )));
        }
        for (action, label) in [
            (Feature::Complete, "Complete"),
            (Feature::Hover, "Hover"),
            (Feature::Signature, "Signature"),
            (Feature::Definition, "Definition"),
            (Feature::Implementation, "Implementation"),
            (Feature::References, "References"),
            (Feature::Outline, "Outline"),
        ] {
            toolbar = toolbar.child(
                button(label, label)
                    .on_click(cx.listener(move |s, _, w, cx| s.language_request(action, w, cx))),
            );
        }
        toolbar = toolbar.child(
            button("lsp-rename", "Rename")
                .on_click(cx.listener(|s, _, w, cx| s.open_bar(commands::Bar::Rename, w, cx))),
        );
        let mut list = div()
            .id("language-results")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if !state.message.is_empty() {
            list = list.child(state.message.clone());
        }
        if let Some(client) = client {
            let document = self.current_lsp_document(cx);
            let diagnostics = document
                .map(|d| d.diagnostics.as_slice())
                .unwrap_or_default();
            list = list
                .child(format!(
                    "{}   ·   {}   ·   {} files   ·   {} diagnostics",
                    client.name,
                    client.root.display(),
                    client.documents.len(),
                    diagnostics.len()
                ))
                .child(
                    div()
                        .text_color(rgb(0x9caec9))
                        .whitespace_normal()
                        .child(client.program.display().to_string()),
                )
                .when(
                    document.is_some() || client.capabilities.is_none(),
                    |list| list.child(div().whitespace_normal().child(client.info.clone())),
                );
            for (i, location) in client
                .results
                .iter()
                .filter(|_| document.is_some())
                .cloned()
                .enumerate()
            {
                list = list.child(
                    button(("location", i), location.label).on_click(cx.listener(
                        move |s, _, w, cx| {
                            s.open_lsp_target(
                                location.path.clone(),
                                location.line,
                                location.column,
                                w,
                                cx,
                            )
                        },
                    )),
                );
            }
            for (i, (range, label)) in diagnostics.iter().cloned().enumerate() {
                let source = document.map(|d| (d.uri.clone(), d.version, d.source));
                list = list.child(
                    button(("diagnostic", i), label)
                        .whitespace_normal()
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.current_lsp_document(cx).is_some_and(|d| {
                                Some((d.uri.clone(), d.version, d.source)) == source
                            }) {
                                s.editor
                                    .update(cx, |e, cx| e.select_range(range.clone(), cx));
                                s.show_editor(w, cx);
                            }
                        })),
                );
            }
        } else if state.message.is_empty() {
            list=list.child("Open a supported source file and start a trusted server. Ctrl+Space also works offline.");
        }
        for (i, c) in state.background.iter().enumerate() {
            let name = format!(
                "{}  ·  {}  ·  {} files",
                c.name,
                c.root.display(),
                c.documents.len()
            );
            let started = c.started;
            list = list.child(
                bar()
                    .child(button(("lsp-stop-idle", i), "Stop").on_click(cx.listener(
                        move |s, _, _, cx| {
                            s.ide.language.background.retain(|c| c.started != started);
                            cx.notify();
                        },
                    )))
                    .child(div().truncate().text_color(rgb(0x9caec9)).child(name)),
            );
        }
        pane().child(toolbar).child(list)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    fn buffer(text: &str) -> TextSnapshot {
        ale_editor_core::EditorBuffer::with_text(text).text_snapshot()
    }
    #[test]
    fn outline_supports_flat_and_hierarchical_locations() {
        let uri = Url::parse("file:///test.rs").unwrap();
        let pos = json!({"start":{"line":2,"character":4}});
        let entries = json!([{"name":"Item","selectionRange":pos,"children":[{"name":"new","selectionRange":pos}]},
            {"name":"main","location":{"uri":uri.as_str(),"range":pos}}]);
        let mut results = vec![];
        outline(&entries, &uri, 0, &mut results);
        assert_eq!(results.len(), 3);
        assert!(results[1].label.starts_with("  new"));
        assert_eq!((results[2].line, results[2].column), (3, 5));
    }

    #[test]
    fn utf16_positions_reject_split_surrogates_and_invalid_edits() {
        let doc = Document {
            uri: Url::parse("file:///test.c").unwrap(),
            snapshot: buffer("a\r\nλ🦀foo"),
            version: 1,
            source: None,
            diagnostics: vec![],
        };
        assert_eq!(doc.position(5).unwrap(), json!({"line":1,"character":3}));
        assert_eq!(doc.offset(&json!({"line":1,"character":2})), None);
        let range = json!({"start":doc.position(5),"end":doc.position(8)});
        let rows = choices(
            &doc,
            8,
            &json!([{"label":"foobar","textEdit":{"range":range,"newText":"foobar"}},{"label":"foo","insertTextFormat":2}]),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].range, 5..8);
    }
    #[gpui::test]
    fn offline_completion_undo_and_dismiss(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("gesture gest");
        cx.dispatch_action(CompleteWord);
        cx.simulate_keystrokes("tab");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "gesture gesture"));
        cx.simulate_keystrokes("secondary-z");
        cx.dispatch_action(CompleteWord);
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "gesture gest"));
    }
    pub(super) fn until(client: &mut Client, done: impl Fn(&Client) -> bool) -> Vec<Choice> {
        let start = Instant::now();
        while !done(client) {
            assert!(
                start.elapsed() < Duration::from_secs(25),
                "timeout {} {} {:?}",
                client.name,
                client.info,
                client.document().map(|doc| &doc.diagnostics)
            );
            if let Some(msg) = client.peer.next().unwrap() {
                if let Some((_, items)) = client.handle(msg).unwrap() {
                    return items;
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        vec![]
    }
    #[test]
    #[ignore = "requires installed clangd and rust-analyzer"]
    fn real_servers() {
        for rust in [false, true] {
            let dir = crate::persistence::fixture();
            let mut c = Client::start(
                dir.path().into(),
                if rust {
                    Server::RustAnalyzer
                } else {
                    Server::Clangd
                },
            )
            .unwrap();
            until(&mut c, |c| c.capabilities.is_some());
            let path = dir.path().join(if rust { "main.rs" } else { "source λ.c" });
            let lang = if rust {
                SyntaxLanguage::Rust
            } else {
                SyntaxLanguage::C
            };
            let good = if rust {
                "fn main() { let x = 1; }"
            } else {
                "int answer(void){return 42;}\nint main(void){return answer();}"
            };
            std::fs::write(&path, good).unwrap();
            c.sync(&path, lang, buffer(good)).unwrap();
            if !rust {
                let bad = "int answer(void){return 42;}\nint main(void){/*🦀*/return ans;}";
                c.sync(&path, lang, buffer(bad)).unwrap();
                until(&mut c, |c| !c.document().unwrap().diagnostics.is_empty());
                let caret = bad.chars().count() - 2;
                c.ask(Feature::Complete, caret).unwrap();
                let items = until(&mut c, |c| c.request.is_none());
                assert!(
                    items.iter().any(|i| i.text.contains("answer")),
                    "{:?} {}",
                    items,
                    c.info
                );
                c.sync(&path, lang, buffer(good)).unwrap();
                c.ask(Feature::Hover, good.len() - 6).unwrap();
                let stale = c.seq;
                c.ask(Feature::Definition, good.len() - 6).unwrap();
                c.handle(json!({"id":stale,"result":{"contents":"stale"}}))
                    .unwrap();
                assert_ne!(c.info, "stale");
                until(&mut c, |c| c.request.is_none());
                assert!(!c.results.is_empty(), "{}", c.info);
                c.ask(Feature::Outline, 0).unwrap();
                until(&mut c, |c| c.request.is_none());
                assert!(
                    c.results.iter().any(|l| l.label.contains("answer")),
                    "{}",
                    c.info
                );
                c.ask(Feature::References, good.len() - 6).unwrap();
                until(&mut c, |c| c.request.is_none());
                assert!(c.results.len() >= 2, "{}", c.info);
                assert!(c.document().unwrap().diagnostics.is_empty());
                c.naming = Some(("answer".into(), "solution".into()));
                c.ask(Feature::Rename, 4).unwrap();
                until(&mut c, |c| c.request.is_none());
                let plans = c
                    .rename
                    .take()
                    .unwrap_or_else(|| panic!("{}", c.info))
                    .plans()
                    .unwrap();
                assert_eq!(plans[0].0.after, good.replace("answer", "solution"));
            } else {
                c.sync(
                    &path,
                    lang,
                    buffer("fn main() { let y = 2; }\nfn unsaved() {}"),
                )
                .unwrap();
                c.ask(Feature::Outline, 0).unwrap();
                until(&mut c, |c| c.request.is_none());
                assert!(
                    c.results.iter().any(|l| l.label.contains("unsaved")),
                    "{}",
                    c.info
                );
            }
            c.close().unwrap();
            assert!(c.documents.is_empty());
        }
    }
    #[test]
    #[ignore = "requires clangd with a local background index"]
    fn clangd_rename_tracks_declarations_and_skips_shadowed_local() {
        let dir = crate::persistence::fixture();
        let root = dir.path();
        let source = root.join("lib.c");
        let main = root.join("main.c");
        let body = "#include \"api.h\"\nint answer(void){return 42;}\n";
        std::fs::write(root.join("api.h"), "int answer(void);\n").unwrap();
        std::fs::write(&source, body).unwrap();
        std::fs::write(&main,"#include \"api.h\"\nint other(void){int answer=9; return answer;}\nint main(void){return answer();}\n").unwrap();
        let commands = [&source, &main].map(
            |path| json!({"directory":root,"file":path,"arguments":["/usr/bin/cc","-c",path]}),
        );
        std::fs::write(
            root.join("compile_commands.json"),
            serde_json::to_vec(&commands).unwrap(),
        )
        .unwrap();
        let mut client = Client::start(root.into(), Server::Clangd).unwrap();
        until(&mut client, |c| c.capabilities.is_some());
        client
            .sync(&source, SyntaxLanguage::C, buffer(body))
            .unwrap();
        let caret = body.find("answer").unwrap();
        let start = Instant::now();
        loop {
            client.ask(Feature::References, caret).unwrap();
            until(&mut client, |c| c.request.is_none());
            if client.results.iter().any(|location| location.path == main) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(12), "{}", client.info);
            std::thread::sleep(Duration::from_millis(100));
        }
        client.naming = Some(("answer".into(), "solution".into()));
        client.ask(Feature::Rename, caret).unwrap();
        until(&mut client, |c| c.request.is_none());
        let plans = client
            .rename
            .take()
            .unwrap_or_else(|| panic!("{}", client.info))
            .plans()
            .unwrap();
        assert_eq!(plans.len(), 3);
        let edited = &plans.iter().find(|(f, _)| f.path == main).unwrap().0.after;
        assert!(edited.contains("return solution();"));
        assert!(edited.contains("int answer=9; return answer;"));
    }
    #[test]
    #[ignore = "requires rust-analyzer, Cargo and rust-src"]
    fn rust_analyzer_renames_symbol_and_completes_unsaved_text() {
        let dir = crate::persistence::fixture();
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let path = root.join("src/lib.rs");
        let good = "pub fn answer() -> u8 { 42 }\npub fn result() -> u8 { answer() }\n";
        std::fs::write(&path, good).unwrap();
        let mut client = Client::start(root.into(), Server::RustAnalyzer).unwrap();
        until(&mut client, |c| c.capabilities.is_some());
        let bad = good.replace(" { answer() }", " { ans }");
        client
            .sync(&path, SyntaxLanguage::Rust, buffer(&bad))
            .unwrap();
        let start = Instant::now();
        loop {
            client
                .ask(Feature::Complete, bad.rfind("ans").unwrap() + 3)
                .unwrap();
            let rows = until(&mut client, |c| c.request.is_none());
            if rows.iter().any(|row| row.text.contains("answer")) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "{rows:?} {}",
                client.info
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        client
            .sync(&path, SyntaxLanguage::Rust, buffer(good))
            .unwrap();
        // Local completions can be available before the Cargo workspace
        // has finished loading, when rename still returns a null result.
        let rename = loop {
            client.naming = Some(("answer".into(), "solution".into()));
            client
                .ask(Feature::Rename, good.find("answer").unwrap())
                .unwrap();
            until(&mut client, |c| c.request.is_none());
            if let Some(rename) = client.rename.take() {
                break rename;
            }
            assert!(start.elapsed() < Duration::from_secs(40), "{}", client.info);
            std::thread::sleep(Duration::from_millis(200));
        };
        let plans = rename
            .plans()
            .unwrap_or_else(|e| panic!("{e} {}", rename.edit));
        assert_eq!(plans[0].0.after, good.replace("answer", "solution"));
    }

    #[test]
    fn completion_triggers_distinguish_members_from_ranges_and_numbers() {
        for text in ["ptr->", "value.", "std::", "map[0].", "αβ", "foo()."] {
            assert!(suggest_after(&buffer(text), text.chars().count()), "{text}");
        }
        for text in ["", "a", "1.", "a..", ":", "-> ", "x >"] {
            assert!(
                !suggest_after(&buffer(text), text.chars().count()),
                "{text}"
            );
        }
    }
    #[test]
    fn signatures_support_utf16_offsets_and_active_overload() {
        let mut result = json!({"activeSignature":1,"activeParameter":0,"signatures":[
            {"label":"overload()"},
            {"label":"f(😀, λ)","activeParameter":1,"parameters":[{"label":[2,4]},
                {"label":[6,7],"documentation":{"value":"Scale"}}]}]});
        assert_eq!(
            signature_help(&result).unwrap(),
            "2 of 2  ·  f(😀, λ)\nArgument 2  ·  λ\nScale"
        );
        result["signatures"][1]["activeParameter"] = json!(0);
        assert!(signature_help(&result).unwrap().ends_with("😀"));
        result["signatures"][1]["parameters"][0]["label"] = json!([2, 3]);
        assert_eq!(signature_help(&result).unwrap(), "2 of 2  ·  f(😀, λ)");
        assert!(signature_help(&Value::Null).is_none());
    }
    #[test]
    #[ignore = "requires clangd"]
    fn clangd_provides_member_completion_and_active_argument() {
        let dir = crate::persistence::fixture();
        let path = dir.path().join("call.c");
        let text = "struct Point { int height; };\nint scale(int x, int factor);\nint main(void) { struct Point point; return scale(point.height, 3); }\n";
        std::fs::write(&path, text).unwrap();
        let mut client = Client::start(dir.path().into(), Server::Clangd).unwrap();
        until(&mut client, |c| c.capabilities.is_some());
        client.sync(&path, SyntaxLanguage::C, buffer(text)).unwrap();
        client
            .ask(Feature::Signature, text.find("3)").unwrap())
            .unwrap();
        until(&mut client, |c| c.request.is_none());
        assert!(
            client.info.contains("Argument 2") && client.info.contains("factor"),
            "{}",
            client.info
        );
        let partial = text.replace("point.height", "point.");
        client
            .sync(&path, SyntaxLanguage::C, buffer(&partial))
            .unwrap();
        client
            .ask(Feature::Complete, partial.find("point.").unwrap() + 6)
            .unwrap();
        let choices = until(&mut client, |c| c.request.is_none());
        assert!(
            choices.iter().any(|item| item.text == "height"),
            "{choices:?}"
        );
    }

    #[test]
    #[ignore = "requires clangd"]
    fn clangd_finds_cpp_method_implementation() {
        let dir = crate::persistence::fixture();
        let path = dir.path().join("interface.cpp");
        let code = "struct Shape { virtual int area() = 0; };\nstruct Square : Shape { int area() override {return 4;} };\n";
        std::fs::write(&path, code).unwrap();
        let mut client = Client::start(dir.path().into(), Server::Clangd).unwrap();
        until(&mut client, |c| c.capabilities.is_some());
        client
            .sync(&path, SyntaxLanguage::Cpp, buffer(code))
            .unwrap();
        client
            .ask(Feature::Implementation, code.find("area").unwrap())
            .unwrap();
        until(&mut client, |c| c.request.is_none());
        assert!(
            client
                .results
                .iter()
                .any(|loc| loc.line == 2 && loc.path == path),
            "{}",
            client.info
        );
    }
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires bubblewrap and Python 3"]
    fn manifest_server_receives_unsaved_documents() {
        let root = crate::persistence::fixture();
        let files = crate::persistence::fixture();
        let script = root.path().join("fake.py");
        std::fs::write(&script, include_str!("../../tests/fixtures/lesson_lsp.py")).unwrap();
        let manifest = json!({
            "schema": 1, "id":"lesson", "name":"Lessons",
            "languages":[{"id":"lessondata", "extensions":["lessondata"], "grammar":"json",
                "server":{"executable":"/usr/bin/python3","args":["-I","-S",script]}}]
        });
        std::fs::write(files.path().join("test.json"), manifest.to_string()).unwrap();
        let mut registry = ale_languages::extensions::Registry::load(files.path()).unwrap();
        assert!(registry.language("lessondata").is_none());
        registry.toggle(0);
        let profile = registry.language("lessondata").unwrap();
        let server = Server::Extension {
            id: profile.id.clone(),
            tool: profile.server.clone().unwrap(),
        };
        let path = root.path().join("config.lessondata");
        let lang = SyntaxLanguage::from_id(&profile.grammar).unwrap();
        let mut client = Client::start(root.path().into(), server).unwrap();
        until(&mut client, |c| c.capabilities.is_some());
        client.sync(&path, lang, buffer("{}")).unwrap();
        client
            .sync(&path, lang, buffer(r#"{"unsaved":true}"#))
            .unwrap();
        client.ask(Feature::Outline, 0).unwrap();
        until(&mut client, |c| c.request.is_none());
        assert!(
            client
                .results
                .iter()
                .any(|r| r.label.contains("unsaved") && r.path == path)
        );
        client.close().unwrap();
        assert!(!path.exists());
    }

    #[test]
    #[ignore = "requires vscode-json-language-server"]
    fn json_server_follows_unsaved_edits() {
        let dir = crate::persistence::fixture();
        let file = dir.path().join("test document λ.json");
        let original = r#"{"answer":42}"#;
        std::fs::write(&file, original).unwrap();
        let mut client = Client::start(dir.path().into(), Server::Json).unwrap();
        until(&mut client, |c| c.capabilities.is_some());
        client
            .sync(&file, SyntaxLanguage::Json, buffer(original))
            .unwrap();
        client
            .sync(&file, SyntaxLanguage::Json, buffer(r#"{"unsaved":42}"#))
            .unwrap();
        client.ask(Feature::Outline, 0).unwrap();
        until(&mut client, |c| c.request.is_none());
        assert!(
            client
                .results
                .iter()
                .any(|r| r.label.contains("unsaved") && r.path == file),
            "Missing outline for {}: {}",
            file.display(),
            client.info
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        client.close().unwrap();
    }

    #[test]
    #[ignore = "requires pyright, typescript-language-server, TypeScript and gopls"]
    fn additional_servers_follow_unsaved_edits() {
        use SyntaxLanguage::*;
        for (lang, file, source) in [
            (Python, "main.py", "def answer():\n    return 42\n"),
            (
                Go,
                "main.go",
                "package main\nfunc answer() int { return 42 }\n",
            ),
            (
                JavaScript,
                "main.js",
                "export function answer() { return 42; }\n",
            ),
            (
                Jsx,
                "main.jsx",
                "export function answer() { return <a/>; }\n",
            ),
            (
                TypeScript,
                "main.ts",
                "export function answer(): number { return 42; }\n",
            ),
            (
                Tsx,
                "main.tsx",
                "export function answer() { return <a/>; }\n",
            ),
        ] {
            let dir = crate::persistence::fixture();
            let path = dir.path().join(file);
            std::fs::write(&path, source).unwrap();
            if lang == Go {
                std::fs::write(
                    dir.path().join("go.mod"),
                    "module example.org/fixture\n\ngo 1.22\n",
                )
                .unwrap();
            }
            let mut c = Client::start(dir.path().into(), Server::builtin(lang)).unwrap();
            until(&mut c, |c| c.capabilities.is_some());
            c.sync(&path, lang, buffer(source)).unwrap();
            let updated = source.replace("answer", "unsaved");
            c.sync(&path, lang, buffer(&updated)).unwrap();
            let start = Instant::now();
            loop {
                c.ask(Feature::Outline, 0).unwrap();
                until(&mut c, |c| c.request.is_none());
                if c.results
                    .iter()
                    .any(|l| l.label.contains("unsaved") && l.path == path)
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(12),
                    "{file} {}",
                    c.info
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
            c.close().unwrap();
        }
    }
}
