//! Versioned, declarative extensions. Discovery only reads bounded JSON files.
//! The host owns consent, tool invocation, and applying edits to a document.
use super::SyntaxLanguage;
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 64;
const MAX_BYTES: u64 = 64 * 1024;
const MAX_COMMANDS: usize = 256;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub languages: Vec<Language>,
    #[serde(default)]
    pub snippets: Vec<Snippet>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Language {
    pub id: String,
    pub extensions: Vec<String>,
    pub grammar: String,
    pub server: Option<Server>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    pub title: String,
    pub scope: String,
    pub body: String,
}

impl Snippet {
    /// Expand the template only once. The selected text may itself contain
    /// placeholder literals. The returned caret is a scalar offset.
    pub fn expand(&self, selection: &str, newline: &str, indent: &str) -> (String, usize) {
        let template = self.body.replace('\n', &format!("{newline}{indent}"));
        let expand = |text: &str| text.replace("${selection}", selection);
        if let Some((start, end)) = template.split_once("$0") {
            let mut text = expand(start);
            let caret = text.chars().count();
            text.push_str(&expand(end));
            (text, caret)
        } else {
            let text = expand(&template);
            let caret = text.chars().count();
            (text, caret)
        }
    }
}

#[derive(Default)]
pub struct Registry {
    pub packages: Vec<Manifest>,
    pub errors: Vec<String>,
    enabled: HashSet<usize>,
}

fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 96 && !s.chars().any(char::is_control)
}
fn identifier(id: &str) -> bool {
    label(id)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

impl Registry {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("Use an absolute extension folder.".into());
        }
        let mut files = Vec::new();
        let entries = fs::read_dir(path).map_err(|e| format!("{} · {e}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let file = entry.path();
            if file.extension().is_some_and(|ext| ext == "json") {
                if files.len() >= MAX_FILES {
                    return Err("Use at most 64 JSON manifests.".into());
                }
                files.push(file);
            }
        }
        files.sort();
        let mut registry = Self::default();
        for file in files {
            if let Err(reason) = registry.load_one(&file) {
                registry.errors.push(format!(
                    "{} · {reason}",
                    file.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
        }
        Ok(registry)
    }

    fn load_one(&mut self, path: &Path) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return Err("Expected a regular manifest up to 64 KiB.".into());
        }
        let mut data = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
        if data.len() as u64 > MAX_BYTES {
            return Err("Manifest exceeds 64 KiB.".into());
        }
        let m: Manifest = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        if m.schema != 1
            || !identifier(&m.id)
            || !label(&m.name)
            || self.packages.iter().any(|p| p.id == m.id)
        {
            return Err("Expected schema 1, a unique id and a display name.".into());
        }
        if (m.languages.is_empty() && m.snippets.is_empty())
            || m.languages.len() > 16
            || m.snippets.len() > 64
            || m.snippets.len()
                + self
                    .packages
                    .iter()
                    .map(|p| p.snippets.len())
                    .sum::<usize>()
                > MAX_COMMANDS
        {
            return Err("Empty package or contribution limit exceeded.".into());
        }
        let mut ids = HashSet::new();
        let mut suffixes = HashSet::new();
        for language in self
            .packages
            .iter()
            .flat_map(|p| &p.languages)
            .chain(&m.languages)
        {
            if !identifier(&language.id)
                || SyntaxLanguage::from_id(&language.id).is_some()
                || !ids.insert(&language.id)
                || SyntaxLanguage::from_id(&language.grammar).is_none()
                || language.extensions.is_empty()
                || language.extensions.len() > 16
            {
                return Err(format!(
                    "Invalid or conflicting language or grammar · {}",
                    language.id
                ));
            }
            for ext in &language.extensions {
                if !identifier(ext)
                    || ext.contains('.')
                    || SyntaxLanguage::from_extension(ext).is_some()
                    || !suffixes.insert(ext)
                {
                    return Err(format!("Invalid or reserved file extension · {ext}"));
                }
            }
            if let Some(s) = &language.server
                && (!s.executable.is_absolute()
                    || s.executable.to_string_lossy().chars().any(char::is_control)
                    || s.args.len() > 32
                    || s.args
                        .iter()
                        .any(|a| a.len() > 1024 || a.chars().any(char::is_control)))
            {
                return Err(
                    "Use an absolute server executable and at most 32 plain arguments.".into(),
                );
            }
        }
        let mut names = HashSet::new();
        for item in &m.snippets {
            if !label(&item.title)
                || !names.insert(&item.title)
                || !(item.scope == "*"
                    || SyntaxLanguage::from_id(&item.scope).is_some()
                    || m.languages.iter().any(|l| l.id == item.scope))
                || item.body.is_empty()
                || item.body.len() > 8192
                || item
                    .body
                    .chars()
                    .any(|c| c.is_control() && c != '\t' && c != '\n')
                || item.body.matches("$0").count() > 1
                || item.body.matches("${selection}").count() > 1
            {
                return Err(format!("Invalid snippet · {}", item.title));
            }
        }
        self.packages.push(m);
        Ok(())
    }

    pub fn enabled(&self, index: usize) -> bool {
        self.enabled.contains(&index)
    }
    pub fn toggle(&mut self, index: usize) {
        if index < self.packages.len() && !self.enabled.remove(&index) {
            self.enabled.insert(index);
        }
    }
    pub fn language(&self, extension: &str) -> Option<&Language> {
        self.packages
            .iter()
            .enumerate()
            .filter(|(i, _)| self.enabled(*i))
            .flat_map(|(_, p)| &p.languages)
            .find(|l| {
                l.extensions
                    .iter()
                    .any(|ext| ext.eq_ignore_ascii_case(extension))
            })
    }
    pub fn snippets<'a>(
        &'a self,
        scope: &'a str,
    ) -> impl Iterator<Item = (usize, usize, &'a Snippet)> + 'a {
        self.packages
            .iter()
            .enumerate()
            .filter(|(i, _)| self.enabled(*i))
            .flat_map(move |(i, p)| {
                p.snippets
                    .iter()
                    .enumerate()
                    .filter(move |(_, s)| s.scope == "*" || s.scope == scope)
                    .map(move |(j, s)| (i, j, s))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn discovery_is_inert_and_isolates_bad_manifests() {
        let tmp = tempfile::tempdir().unwrap();
        let valid = include_str!("../../../examples/extensions/teaching.json");
        fs::write(tmp.path().join("a.json"), valid).unwrap();
        fs::write(tmp.path().join("duplicate.json"), valid).unwrap();
        fs::write(tmp.path().join("bad.json"), "{").unwrap();
        fs::write(tmp.path().join("large.json"), vec![b'x'; 65537]).unwrap();
        let mut r = Registry::load(tmp.path()).unwrap();
        assert_eq!(r.errors.len(), 3, "{:?}", r.errors);
        assert!(r.language("lesson").is_none());
        assert_eq!(r.snippets("python").count(), 0);
        r.toggle(0);
        assert_eq!(r.language("LESSON").unwrap().grammar, "python");
        assert_eq!(r.snippets("python").count(), 1);
        assert_eq!(r.snippets("go").count(), 0);
        r.toggle(0);
        assert!(r.language("lesson").is_none());
    }
    #[test]
    fn reject_reserved_suffixes_commands_bad_scopes_and_relative_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let base: serde_json::Value =
            serde_json::from_str(include_str!("../../../examples/extensions/teaching.json"))
                .unwrap();
        for (i, (key, value)) in [
            ("/schema", json!(2)),
            ("/languages/0/extensions", json!(["rs"])),
            ("/languages/0/grammar", json!("unknown")),
            ("/languages/0/server", json!({"executable":"local"})),
            ("/snippets/0/body", json!("$0$0")),
            ("/snippets/0/scope", json!("missing")),
            ("/snippets/0", json!({"command":"run"})),
        ]
        .into_iter()
        .enumerate()
        {
            let mut m = base.clone();
            *m.pointer_mut(key).unwrap() = value;
            fs::write(tmp.path().join(format!("{i}.json")), m.to_string()).unwrap();
        }
        let r = Registry::load(tmp.path()).unwrap();
        assert!(r.packages.is_empty());
        assert_eq!(r.errors.len(), 7);
    }
    #[test]
    fn preserves_selected_placeholders_crlf_and_unicode() {
        let snippet = Snippet {
            title: "Wrap".into(),
            scope: "*".into(),
            body: "λ\n\t${selection}$0\nend".into(),
        };
        let (text, caret) = snippet.expand("🦀$0", "\r\n", "  ");
        assert_eq!(text, "λ\r\n  \t🦀$0\r\n  end");
        assert_eq!(caret, 9);
    }
}
