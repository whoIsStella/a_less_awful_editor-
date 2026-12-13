//! Source breakpoint options, validated against the adapter before launch.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Rule {
    #[default]
    Always,
    Condition(String),
    Hit(u32),
    Log(String),
}
impl Rule {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        if text.len() > 512 || text.chars().any(char::is_control) {
            return Err("Use a single line of up to 512 bytes.".into());
        }
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::Always);
        }
        match text.split_once(' ') {
            Some(("if", expr)) => Ok(Self::Condition(expr.trim().into())),
            Some(("log", message)) => Ok(Self::Log(message.trim().into())),
            Some(("hit", n)) => n
                .trim()
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .map(Self::Hit)
                .ok_or_else(|| "Enter a positive hit count.".into()),
            _ => Err("Start with if, hit or log. Leave blank to stop every time.".into()),
        }
    }
    pub(super) fn input(&self) -> String {
        match self {
            Self::Always => String::new(),
            Self::Condition(expr) => format!("if {expr}"),
            Self::Hit(n) => format!("hit {n}"),
            Self::Log(message) => format!("log {message}"),
        }
    }
    pub(super) fn check(&self, caps: &Value) -> Result<(), String> {
        let capability = match self {
            Self::Always => return Ok(()),
            Self::Condition(_) => "supportsConditionalBreakpoints",
            Self::Hit(_) => "supportsHitConditionalBreakpoints",
            Self::Log(_) => "supportsLogPoints",
        };
        if caps[capability] != true {
            return Err(format!(
                "The adapter does not support this breakpoint. Remove or edit “{}”.",
                self.input()
            ));
        }
        Ok(())
    }
    pub(super) fn request(&self, line: usize) -> Value {
        match self {
            Self::Always => json!({"line":line}),
            Self::Condition(expr) => json!({"line":line,"condition":expr}),
            Self::Hit(n) => json!({"line":line,"hitCondition":n.to_string()}),
            Self::Log(message) => json!({"line":line,"logMessage":message}),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Breakpoint {
    pub rule: Rule,
    pub status: String,
}

impl Breakpoint {
    pub(super) fn new(rule: Rule) -> Self {
        Self {
            rule,
            status: "pending".into(),
        }
    }
    pub(super) fn label(&self) -> String {
        let rule = self.rule.input();
        if rule.is_empty() {
            self.status.clone()
        } else {
            format!("{rule} · {}", self.status)
        }
    }
}

pub(super) type Group = BTreeMap<usize, Breakpoint>;

impl Debugger {
    pub(super) fn toggle(&mut self, path: PathBuf, line: usize) -> Result<(), String> {
        let exists = self
            .points
            .get(&path)
            .is_some_and(|g| g.contains_key(&line));
        self.set_rule(path, line, (!exists).then_some(Rule::Always))
    }

    pub(super) fn set_rule(
        &mut self,
        path: PathBuf,
        line: usize,
        rule: Option<Rule>,
    ) -> Result<(), String> {
        let mut updated = self.points.get(&path).cloned().unwrap_or_default();
        if let Some(rule) = rule {
            if !updated.contains_key(&line)
                && self.points.values().map(Group::len).sum::<usize>() >= 64
            {
                return Err("At most 64 breakpoints per window.".into());
            }
            updated.insert(line, Breakpoint::new(rule));
        } else {
            updated.remove(&line);
        }
        if let Some(session) = &mut self.session
            && session.adapter == Adapter::for_target(&path)
        {
            if let Some(caps) = &session.capabilities {
                for point in updated.values() {
                    point.rule.check(caps)?;
                }
            }
            if session.configured {
                session.set_points(&path, Some(&updated))?;
            } else if let Some(queue) = &mut session.configuring
                && !queue.contains(&path)
            {
                queue.push_back(path.clone());
            }
        }
        if updated.is_empty() {
            self.points.remove(&path);
        } else {
            self.points.insert(path, updated);
        }
        Ok(())
    }
}

impl AppShell {
    pub(crate) fn breakpoint_rule(&self) -> String {
        let state = &self.ide.debugger;
        state
            .edit_target
            .as_ref()
            .and_then(|(p, line, _)| state.points.get(p)?.get(line))
            .map(|bp| bp.rule.input())
            .unwrap_or_default()
    }
    pub(crate) fn save_breakpoint_rule(&mut self, input: &str, cx: &mut Context<Self>) -> bool {
        let state = &mut self.ide.debugger;
        let Some((path, line, revision)) = &state.edit_target else {
            return false;
        };
        let view = self.editor.read(cx);
        if self.path.as_ref() != Some(path)
            || view.content_revision() != *revision
            || view.cursor().line + 1 != *line
        {
            state.status = "Source changed. Reopen the breakpoint editor.".into();
            return false;
        }
        let line = *line;
        let path = path.clone();
        match Rule::parse(input).and_then(|rule| state.set_rule(path, line, Some(rule))) {
            Ok(()) => {
                state.status = format!("Updated breakpoint on line {line}.");
                state.edit_target = None;
                true
            }
            Err(e) => {
                state.status = e;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules_require_capabilities_and_validate_inputs() {
        for (text, field, value) in [
            ("if n > 0", "condition", "n > 0"),
            ("hit 12", "hitCondition", "12"),
            ("log arg {n}", "logMessage", "arg {n}"),
        ] {
            let rule = Rule::parse(text).unwrap();
            assert_eq!(rule.input(), text);
            assert!(rule.check(&json!({})).is_err());
            assert_eq!(rule.request(17)[field], value);
        }
        for invalid in ["hit 0", "hit -1", "if ", "log", "invalid", "if x\ny"] {
            assert!(Rule::parse(invalid).is_err());
        }
        assert_eq!(Rule::parse("").unwrap().request(1), json!({"line":1}));
    }

    #[gpui::test]
    fn edit_replace_and_remove_a_rule(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        let path = PathBuf::from("main.py");
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.path = Some(path.clone());
                s.debug_action(DebugAction::EditBreakpoint, w, cx);
            })
        });
        for input in ["if count == 2", "log counter {count}"] {
            cx.simulate_input(input);
            cx.simulate_keystrokes("enter");
            cx.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    assert_eq!(s.ide.debugger.points[&path][&1].rule.input(), input);
                    s.debug_action(DebugAction::EditBreakpoint, w, cx);
                })
            });
        }
        cx.simulate_keystrokes("escape");
        cx.dispatch_action(ToggleBreakpoint);
        cx.update(|_, cx| assert!(shell.read(cx).ide.debugger.points.is_empty()));
    }
}
