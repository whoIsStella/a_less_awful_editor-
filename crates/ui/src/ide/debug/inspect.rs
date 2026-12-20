//! DAP variable references only live until resume. Reset on any frame
//! change, and request children lazily, without issuing evaluate commands.
use super::*;
use std::collections::HashSet;

const MAX_ROWS: usize = 300;
const MAX_DEPTH: usize = 6;
const MAX_REFERENCES: usize = 64;
#[derive(Debug)]
pub(super) struct Variable {
    pub label: String,
    pub reference: i64,
}
impl Variable {
    pub(super) fn new(label: String, body: &Value) -> Self {
        let mut label = label;
        if label.len() > 2048 {
            let mut end = 2048;
            while !label.is_char_boundary(end) {
                end -= 1;
            }
            label.truncate(end);
            label.push('…');
        }
        Self {
            label,
            reference: body["variablesReference"].as_i64().unwrap_or(0).max(0),
        }
    }
}

#[derive(Default)]
pub(super) struct Inspector {
    pub roots: Vec<Variable>,
    children: HashMap<i64, Vec<Variable>>,
    expanded: HashSet<i64>,
    loading: HashSet<i64>,
}

impl Inspector {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(super) fn failed(&mut self, id: i64) {
        self.loading.remove(&id);
        self.expanded.remove(&id);
    }
    pub(super) fn receive(&mut self, id: i64, body: &Value) {
        let items = body["variables"]
            .as_array()
            .into_iter()
            .flatten()
            .take(100)
            .map(|v| {
                Variable::new(
                    format!(
                        "{}  =  {}",
                        v["name"].as_str().unwrap_or("?"),
                        v["value"].as_str().unwrap_or("?")
                    ),
                    v,
                )
            });
        if self.loading.remove(&id) {
            self.children.insert(id, items.collect());
        } else {
            self.roots
                .extend(items.take(MAX_ROWS.saturating_sub(self.roots.len())));
        }
    }
    /// Use a bounded walk even when an object refers to itself.
    pub(super) fn rows(&self) -> Vec<(String, Option<i64>)> {
        let mut out = Vec::new();
        let mut stack: Vec<_> = self.roots.iter().rev().map(|v| (0, v)).collect();
        while let Some((depth, v)) = stack.pop() {
            if out.len() == MAX_ROWS {
                out.push(("Variable display limit reached".into(), None));
                break;
            }
            let id = v.reference;
            let can_open = id > 0 && depth < MAX_DEPTH;
            let expanded = can_open && self.expanded.contains(&id);
            let arrow = if !can_open {
                ""
            } else if self.loading.contains(&id) {
                "… "
            } else if expanded {
                "▾ "
            } else {
                "▸ "
            };
            out.push((
                format!("{}{arrow}{}", "  ".repeat(depth), v.label),
                can_open.then_some(id),
            ));
            if expanded && let Some(children) = self.children.get(&id) {
                stack.extend(children.iter().rev().map(|v| (depth + 1, v)));
            }
        }
        out
    }
}

impl Session {
    pub(super) fn expand(&mut self, reference: i64) -> Result<(), String> {
        if self.phase != Phase::Paused || reference <= 0 {
            return Err("Pause to inspect variables.".into());
        }
        if self.inspector.expanded.remove(&reference) {
            return Ok(());
        }
        if !self.inspector.children.contains_key(&reference)
            && !self.inspector.loading.contains(&reference)
        {
            if self.inspector.children.len() + self.inspector.loading.len() >= MAX_REFERENCES {
                return Err("Variable limit reached. Reselect the frame to reset.".into());
            }
            self.send(
                "variables",
                json!({"variablesReference":reference,"count":100}),
            )?;
            self.inspector.loading.insert(reference);
        }
        self.inspector.expanded.insert(reference);
        Ok(())
    }
    pub(super) fn select_thread(&mut self, id: i64) -> Result<(), String> {
        if self.phase != Phase::Paused || !self.threads.iter().any(|(n, _)| *n == id) {
            return Err("Thread is no longer stopped.".into());
        }
        self.thread = id;
        self.epoch += 1;
        self.selected = 0;
        self.frames.clear();
        self.inspector.clear();
        self.send("stackTrace", json!({"threadId":id,"levels":50}))
    }
    pub(super) fn receive_threads(&mut self, body: &Value) -> Result<(), String> {
        self.threads = body["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .take(100)
            .filter_map(|t| {
                let id = t["id"].as_i64()?;
                let name = t["name"]
                    .as_str()
                    .unwrap_or("Thread")
                    .chars()
                    .take(120)
                    .collect::<String>();
                Some((id, name))
            })
            .collect();
        if self.thread != 0 && !self.threads.iter().any(|(id, _)| *id == self.thread) {
            self.threads
                .insert(0, (self.thread, "Stopped thread".into()));
        }
        if self.thread == 0
            && let Some(&(id, _)) = self.threads.first()
        {
            self.thread = id;
        }
        self.select_thread(self.thread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cyclic_variables_are_bounded_and_collapsible() {
        let mut vars = Inspector::default();
        let body = json!({"variables":[{"name":"self","value":"loop","variablesReference":1}]});
        vars.receive(2, &body);
        vars.loading.insert(1);
        vars.expanded.insert(1);
        vars.receive(1, &body);
        assert_eq!(vars.rows().len(), MAX_DEPTH + 1);
        vars.expanded.remove(&1);
        assert_eq!(vars.rows().len(), 1);
        vars.clear();
        assert!(vars.rows().is_empty() && vars.children.is_empty());
    }
}
