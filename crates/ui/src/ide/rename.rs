//! Only allow text replacements of the requested identifier within this root.
//! No server-supplied commands, file operations or unrelated edits.
use super::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};
use url::Url;
use workspace_search::{SearchMatch, SearchOptions};

pub(crate) struct Rename {
    pub root: PathBuf,
    pub source: PathBuf,
    pub source_start: usize,
    pub versions: BTreeMap<PathBuf, u64>,
    pub before: String,
    pub after: String,
    pub edit: Value,
}

pub(super) fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 128
        && chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}

fn checked_path(root: &Path, uri: &str) -> Result<PathBuf, String> {
    let path = Url::parse(uri)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .ok_or("Expected a local file URL.")?;
    if !path.starts_with(root)
        || path
            .components()
            .any(|part| part.as_os_str() == ".git" || part.as_os_str() == "..")
    {
        return Err("Rename referred to a file outside the editable workspace.".into());
    }
    Ok(path)
}
impl Rename {
    fn changes<'a>(&'a self) -> Result<BTreeMap<PathBuf, &'a [Value]>, String> {
        let mut files = BTreeMap::new();
        let mut insert = |uri: &str, edits: &'a [Value], version: &Value| -> Result<(), String> {
            let path = checked_path(&self.root, uri)?;
            if !version.is_null()
                && !self
                    .versions
                    .get(&path)
                    .is_some_and(|expected| version == *expected)
            {
                return Err("Stale document version.".into());
            }
            if files.len() >= 32 || edits.is_empty() || files.insert(path, edits).is_some() {
                return Err("Duplicate, empty or oversized rename.".into());
            }
            Ok(())
        };
        match (self.edit.get("changes"), self.edit.get("documentChanges")) {
            (Some(Value::Object(_)), None) | (None, Some(Value::Array(_))) => {}
            _ => return Err("Expected a single set of rename edits.".into()),
        }
        if let Some(changes) = self.edit["changes"].as_object() {
            for (uri, edits) in changes {
                insert(
                    uri,
                    edits.as_array().ok_or("Invalid rename edits")?,
                    &Value::Null,
                )?;
            }
        }
        if let Some(changes) = self.edit["documentChanges"].as_array() {
            for change in changes {
                insert(
                    change["textDocument"]["uri"]
                        .as_str()
                        .ok_or("File operations are not supported.")?,
                    change["edits"]
                        .as_array()
                        .ok_or("Invalid document changes")?,
                    &change["textDocument"]["version"],
                )?;
            }
        }
        if !files.contains_key(&self.source)
            || files.values().map(|edits| edits.len()).sum::<usize>() > 10000
        {
            return Err("No valid rename for this file or too many edits.".into());
        }
        Ok(files)
    }

    pub(crate) fn plans(&self) -> Result<Vec<(workspace_replace::FilePlan, DiskVersion)>, String> {
        if !identifier(&self.before) || !identifier(&self.after) || self.before == self.after {
            return Err("Choose a different identifier.".into());
        }
        let options = SearchOptions {
            query: self.before.clone(),
            case_sensitive: true,
            whole_word: true,
            ..Default::default()
        };
        let mut plans = Vec::new();
        let mut bytes = 0;
        for (path, edits) in self.changes()? {
            let loaded = persistence::load(&path)?;
            let text = std::str::from_utf8(loaded.version.bytes()).map_err(|e| e.to_string())?;
            bytes += text.len();
            if bytes > 6 * 1024 * 1024 {
                return Err("Rename exceeds the 6 MiB input budget.".into());
            }
            let digest = Sha256::digest(text.as_bytes()).into();
            let snapshot = loaded.buffer.text_snapshot();
            let mut matches = Vec::new();
            for edit in edits {
                if edit["newText"] != self.after || !edit["annotationId"].is_null() {
                    return Err("The server proposed additional edits. Rename cancelled.".into());
                }
                let point = |pos: &Value| {
                    snapshot.utf16_offset(
                        usize::try_from(pos["line"].as_u64()?).ok()?,
                        usize::try_from(pos["character"].as_u64()?).ok()?,
                    )
                };
                let start = point(&edit["range"]["start"]).ok_or("Invalid rename start")?;
                let end = point(&edit["range"]["end"]).ok_or("Invalid rename end")?;
                matches.push(SearchMatch {
                    path: path.clone(),
                    range: start..end,
                    digest,
                    line: 0,
                    column: 0,
                    preview: String::new(),
                });
            }
            let plan = workspace_replace::plan(text, &matches, &options, &self.after)?;
            if path == self.source
                && !plan
                    .edits
                    .iter()
                    .any(|e| e.range.start == self.source_start)
            {
                return Err("The rename omitted the requested symbol.".into());
            }
            plans.push((plan, loaded.version));
        }
        Ok(plans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn checks_each_open_tabs_own_version() {
        let dir = crate::persistence::fixture();
        let a = dir.path().join("main.c");
        let b = dir.path().join("api.h");
        let change = |path: &Path, version: u64| {
            json!({
                "textDocument": {"uri":Url::from_file_path(path).unwrap().as_str(),"version":version},
                "edits":[{"newText":"after"}]
            })
        };
        let mut rename = Rename {
            root: dir.path().into(),
            source: a.clone(),
            source_start: 0,
            versions: BTreeMap::from([(a.clone(), 1), (b.clone(), 2)]),
            before: "before".into(),
            after: "after".into(),
            edit: json!({"documentChanges":[change(&a,1),change(&b,2)]}),
        };
        assert_eq!(rename.changes().unwrap().len(), 2);
        rename.edit["documentChanges"][1] = change(&b, 1);
        assert!(rename.changes().is_err());
        rename.versions.remove(&b);
        assert!(rename.changes().is_err());
    }

    #[test]
    fn only_the_requested_identifier_changes() {
        let dir = crate::persistence::fixture();
        let source = dir.path().join("main.c");
        std::fs::write(&source, "int original; // original\r\n").unwrap();
        let uri = Url::from_file_path(&source).unwrap();
        let mut r = Rename {
            root: dir.path().into(),
            source: source.clone(),
            source_start: 4,
            versions: BTreeMap::from([(source, 3)]),
            before: "original".into(),
            after: "updated".into(),
            edit: json!({"documentChanges":[{"textDocument":{"uri":uri.as_str(),"version":3},"edits":[{"range":{"start":{"line":0,"character":4},"end":{"line":0,"character":12}},"newText":"updated"}]}]}),
        };
        assert_eq!(
            r.plans().unwrap()[0].0.after,
            "int updated; // original\r\n"
        );
        r.source_start = 17;
        assert!(r.plans().is_err());
        r.source_start = 4;
        r.edit["changes"] = json!({});
        assert!(r.plans().is_err());
        r.edit.as_object_mut().unwrap().remove("changes");
        r.edit["documentChanges"][0]["textDocument"]["version"] = json!(2);
        assert!(r.plans().is_err());
        r.edit["documentChanges"][0]["textDocument"]["version"] = json!(3);
        r.edit["documentChanges"][0]["edits"][0]["newText"] = json!("extra()");
        assert!(r.plans().is_err());
        assert!(checked_path(&r.root, "file:///outside.rs").is_err());
    }
}
