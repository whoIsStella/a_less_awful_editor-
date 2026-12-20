//! Explicit local LLDB and debugpy launches. Never execute the document being inspected
//! or select a project program implicitly.
mod adapter;
mod breakpoints;
mod inspect;
#[cfg(windows)]
mod source_paths;
use super::{
    peer::{Peer, executable},
    *,
};
use adapter::Adapter;
use breakpoints::Group;
use inspect::{Inspector, Variable};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DebugAction {
    Launch,
    Arguments,
    StopOnEntry,
    Toggle,
    EditBreakpoint,
    Pause,
    Over,
    Into,
    Out,
    Stop,
    Watch,
}
/// Snapshot the reviewed launch options before showing the confirmation.
/// Arguments are DAP strings. They are never evaluated by a shell.
#[derive(Default, Clone)]
struct LaunchOptions {
    args: Vec<String>,
    stop_on_entry: bool,
}
impl LaunchOptions {
    fn parse(&mut self, input: &str) -> Result<(), String> {
        if input.len() > 4096 || input.chars().any(char::is_control) {
            return Err("Use a single line of arguments up to 4096 bytes.".into());
        }
        let args = shell_words::split(input).map_err(|_| "Close quotes in program arguments.")?;
        if args.len() > 128 {
            return Err("Use at most 128 program arguments.".into());
        }
        self.args = args;
        Ok(())
    }
    fn describe(&self) -> String {
        let args = if self.args.is_empty() {
            "No program arguments".into()
        } else {
            format!("Arguments  {}", shell_words::join(&self.args))
        };
        if self.stop_on_entry {
            format!("{args} · Stop on entry")
        } else {
            args
        }
    }
}

#[derive(Default)]
pub(super) struct Debugger {
    options: LaunchOptions,
    points: BTreeMap<PathBuf, Group>,
    edit_target: Option<(PathBuf, usize, u64)>,
    watches: Vec<String>,
    session: Option<Session>,
    status: String,
    output: String,
}
struct Frame {
    id: i64,
    label: String,
    path: Option<PathBuf>,
    line: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Running,
    Paused,
    Ended,
}
struct Session {
    adapter: Adapter,
    peer: Peer,
    program: PathBuf,
    #[cfg(windows)]
    source_paths: source_paths::SourcePaths,
    options: LaunchOptions,
    next: u64,
    pending: HashMap<u64, Pending>,
    phase: Phase,
    configured: bool,
    capabilities: Option<Value>,
    configuring: Option<VecDeque<PathBuf>>,
    epoch: u64,
    thread: i64,
    frames: Vec<Frame>,
    selected: usize,
    inspector: Inspector,
    threads: Vec<(i64, String)>,
}
struct Pending {
    method: &'static str,
    args: Value,
    epoch: u64,
    sent: Instant,
}
impl Session {
    fn start(
        program: PathBuf,
        options: LaunchOptions,
        adapter_path: PathBuf,
    ) -> Result<Self, String> {
        let adapter = Adapter::for_target(&program);
        let parent = program.parent().ok_or("Missing program folder")?;
        let peer = Peer::start(adapter_path, vec![], parent);
        let mut session = Self {
            adapter,
            peer,
            #[cfg(windows)]
            source_paths: source_paths::SourcePaths::for_program(&program),
            program,
            options,
            next: 1,
            pending: HashMap::new(),
            phase: Phase::Starting,
            configured: false,
            capabilities: None,
            configuring: None,
            epoch: 0,
            thread: 0,
            frames: vec![],
            selected: 0,
            inspector: Inspector::default(),
            threads: vec![],
        };
        session.send("initialize", adapter.initialize())?;
        Ok(session)
    }
    fn send(&mut self, method: &'static str, args: Value) -> Result<(), String> {
        if self.pending.len() >= 64 {
            return Err("Debugger request queue full.".into());
        }
        let seq = self.next;
        self.next += 1;
        self.peer
            .send(json!({"seq":seq,"type":"request","command":method,"arguments":args}))?;
        self.pending.insert(
            seq,
            Pending {
                method,
                args,
                epoch: self.epoch,
                sent: Instant::now(),
            },
        );
        Ok(())
    }
    // DAP requires the client to finish configuring breakpoints before
    // configurationDone. Keep room in the bounded writer for other requests.
    fn configure(&mut self, points: &BTreeMap<PathBuf, Group>) -> Result<(), String> {
        let Some(mut queue) = self.configuring.take() else {
            return Ok(());
        };
        let mut in_flight = self
            .pending
            .values()
            .filter(|p| p.method == "setBreakpoints")
            .count();
        while in_flight < 8 {
            let Some(path) = queue.pop_front() else {
                break;
            };
            self.set_points(&path, points.get(&path))?;
            in_flight += 1;
        }
        if in_flight == 0 {
            self.send("configurationDone", json!({}))?;
            self.configured = true;
            self.phase = Phase::Running;
        } else {
            self.configuring = Some(queue);
        }
        Ok(())
    }

    fn set_points(&mut self, path: &PathBuf, points: Option<&Group>) -> Result<(), String> {
        #[cfg(windows)]
        if path != &self.program {
            self.source_paths
                .update(path, points.is_some_and(|p| !p.is_empty()));
        }
        let requested = points
            .into_iter()
            .flat_map(|map| map.iter())
            .map(|(line, bp)| bp.rule.request(*line))
            .collect::<Vec<_>>();
        self.send(
            "setBreakpoints",
            json!({"source":{"path":path},"breakpoints":requested}),
        )
    }
    fn select(&mut self, index: usize, watches: &[String]) -> Result<(), String> {
        let id = self
            .frames
            .get(index)
            .ok_or("Frame no longer available.")?
            .id;
        self.selected = index;
        self.epoch += 1;
        self.inspector.clear();
        self.send("scopes", json!({"frameId":id}))?;
        for name in watches {
            self.send(
                "evaluate",
                json!({"expression":name,"frameId":id,"context":"watch"}),
            )?;
        }
        Ok(())
    }
    fn resume(&mut self, method: &'static str) -> Result<(), String> {
        if self.phase != Phase::Paused {
            return Err("Pause the program before stepping.".into());
        }
        self.send(method, json!({"threadId":self.thread}))?;
        self.phase = Phase::Running;
        self.epoch += 1;
        self.frames.clear();
        self.threads.clear();
        self.inspector.clear();
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.send("disconnect", json!({"terminateDebuggee":true}));
    }
}

impl Debugger {
    #[cfg(test)]
    fn launch(&mut self, path: PathBuf, options: LaunchOptions) -> Result<(), String> {
        let executable = Adapter::for_target(&path).executable()?;
        self.launch_with(path, options, executable)
    }

    fn launch_with(
        &mut self,
        path: PathBuf,
        options: LaunchOptions,
        adapter_path: PathBuf,
    ) -> Result<(), String> {
        if !path.is_absolute() || !path.is_file() {
            return Err("Select an existing executable or Python file.".into());
        }
        // The reviewed adapter can disappear while the launch prompt is open.
        // Never silently resolve a different executable after approval.
        if !adapter_path.is_absolute() || !adapter_path.is_file() {
            return Err(format!(
                "Debug adapter unavailable at {}. Check its installation and launch again.",
                adapter_path.display()
            ));
        }
        let session = Session::start(path, options, adapter_path)?;
        let adapter = session.adapter;
        self.session = Some(session);
        self.status = "Starting debugger…".into();
        self.output.clear();
        for (path, group) in &mut self.points {
            for value in group.values_mut() {
                value.status = if Adapter::for_target(path) == adapter {
                    "pending"
                } else {
                    "other adapter"
                }
                .into();
            }
        }
        Ok(())
    }
    pub(super) fn shutdown(&mut self) -> impl FnOnce() + Send + 'static {
        let mut session = self.session.take();
        if let Some(s) = &mut session {
            s.peer.wait_on_drop();
        }
        move || drop(session)
    }
    pub(super) fn active(&self) -> bool {
        self.session.is_some()
    }
    pub(super) fn poll(&mut self) -> bool {
        if self.session.is_none() {
            return false;
        }
        match self.receive() {
            Ok(changed) => changed,
            Err(error) => {
                self.session = None;
                self.status = error;
                true
            }
        }
    }
    fn receive(&mut self) -> Result<bool, String> {
        let mut changed = false;
        for _ in 0..16 {
            let Some(session) = &self.session else {
                break;
            };
            if session
                .pending
                .values()
                .any(|p| p.sent.elapsed() > Duration::from_secs(20))
            {
                return Err("Debugger request timed out. Session stopped.".into());
            }
            let Some(msg) = session.peer.next()? else {
                break;
            };
            self.handle(msg)?;
            changed = true;
            if self
                .session
                .as_ref()
                .is_some_and(|s| s.phase == Phase::Ended)
            {
                self.session = None;
                break;
            }
        }
        Ok(changed)
    }
    fn handle(&mut self, msg: Value) -> Result<(), String> {
        let session = self.session.as_mut().ok_or("Debugger disconnected.")?;
        let body = &msg["body"];
        if msg["type"] == "request" {
            return Err("Unsupported debugger reverse request.".into());
        }
        if let Some(event) = msg["event"].as_str() {
            match event {
                "initialized" => {
                    session.configuring = Some(
                        self.points
                            .keys()
                            .filter(|p| Adapter::for_target(p) == session.adapter)
                            .cloned()
                            .collect(),
                    );
                    session.configure(&self.points)?;
                    self.status = if session.configured {
                        "Running".into()
                    } else {
                        "Configuring breakpoints…".into()
                    };
                }
                "stopped" => {
                    session.phase = Phase::Paused;
                    session.epoch += 1;
                    session.frames.clear();
                    session.inspector.clear();
                    session.threads.clear();
                    session.thread = body["threadId"].as_i64().unwrap_or(0);
                    self.status = format!("Paused · {}", body["reason"].as_str().unwrap_or("stop"));
                    session.send("threads", json!({}))?;
                }
                "continued" => {
                    session.epoch += 1;
                    session.threads.clear();
                    session.phase = Phase::Running;
                    session.frames.clear();
                    session.inspector.clear();
                    self.status = "Running".into();
                }
                "exited" | "terminated" => {
                    self.status = if event == "exited" {
                        format!("Exited with code {}", body["exitCode"])
                    } else {
                        "Terminated".into()
                    };
                    session.phase = Phase::Ended;
                }
                "output" => {
                    self.output.push_str(body["output"].as_str().unwrap_or(""));
                    if self.output.len() > 16_384 {
                        let mut start = self.output.len() - 16_384;
                        while !self.output.is_char_boundary(start) {
                            start += 1;
                        }
                        self.output.drain(..start);
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        let Some(request) = msg["request_seq"]
            .as_u64()
            .and_then(|id| session.pending.remove(&id))
        else {
            return Ok(());
        };
        if matches!(
            request.method,
            "stackTrace" | "scopes" | "variables" | "evaluate" | "threads"
        ) && request.epoch != session.epoch
        {
            return Ok(());
        }
        if msg["success"] != true {
            let message = format!(
                "{} failed: {}",
                request.method,
                msg["message"].as_str().unwrap_or("request rejected")
            );
            if matches!(
                request.method,
                "launch" | "initialize" | "configurationDone"
            ) {
                return Err(message);
            }
            if request.method == "setBreakpoints" && session.configuring.is_some() {
                return Err(message);
            }
            if request.method == "variables" {
                session
                    .inspector
                    .failed(request.args["variablesReference"].as_i64().unwrap_or(0));
            }
            if request.method == "threads" && session.phase == Phase::Paused && session.thread != 0
            {
                session.receive_threads(&Value::Null)?;
            }
            if request.method == "evaluate" {
                session
                    .inspector
                    .roots
                    .push(Variable::new(message, &Value::Null));
            } else {
                if matches!(request.method, "next" | "stepIn" | "stepOut" | "continue") {
                    session.phase = Phase::Paused;
                    session.send("stackTrace", json!({"threadId":session.thread,"levels":50}))?;
                }
                self.status = message;
            }
            return Ok(());
        }
        match request.method {
            "initialize" => {
                for (path, group) in &self.points {
                    if Adapter::for_target(path) == session.adapter {
                        for bp in group.values() {
                            bp.rule.check(body)?;
                        }
                    }
                }
                session.capabilities = Some(body.clone());
                session.send(
                    "launch",
                    session.adapter.launch(&session.program, &session.options),
                )?;
            }
            "setBreakpoints" => {
                if session.configuring.is_some() {
                    session.configure(&self.points)?;
                    if session.configured {
                        self.status = "Running".into();
                    }
                }
                if let Some(path) = request.args["source"]["path"].as_str()
                    && let Some(points) = self.points.get_mut(&PathBuf::from(path))
                {
                    for (i, point) in request.args["breakpoints"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        let line = point["line"].as_u64().unwrap_or(0) as usize;
                        if let Some(entry) = points.get_mut(&line)
                            && entry.rule.request(line) == *point
                        {
                            let bp = &body["breakpoints"][i];
                            entry.status = if bp["verified"] == true {
                                format!(
                                    "verified at {}",
                                    bp["line"].as_u64().unwrap_or(line as u64)
                                )
                            } else {
                                bp["message"].as_str().unwrap_or("unverified").into()
                            };
                        }
                    }
                }
            }
            "threads" if session.phase == Phase::Paused => session.receive_threads(body)?,
            "threads" if session.phase == Phase::Running => {
                let id = body["threads"][0]["id"]
                    .as_i64()
                    .ok_or("No thread to pause.")?;
                session.send("pause", json!({"threadId":id}))?;
            }
            "stackTrace" if session.phase == Phase::Paused => {
                session.frames = body["stackFrames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(50)
                    .filter_map(|frame| {
                        let path = frame["source"]["path"].as_str().map(PathBuf::from);
                        #[cfg(windows)]
                        let path = path.map(|p| session.source_paths.editor_path(p));
                        let line = frame["line"].as_u64().unwrap_or(1).max(1) as usize;
                        let label = format!(
                            "{}  {}:{line}",
                            frame["name"].as_str().unwrap_or("?"),
                            path.as_ref()
                                .and_then(|p| p.file_name())
                                .and_then(|s| s.to_str())
                                .unwrap_or("?")
                        );
                        Some(Frame {
                            id: frame["id"].as_i64()?,
                            path,
                            label,
                            line,
                        })
                    })
                    .collect();
                if !session.frames.is_empty() {
                    session.select(0, &self.watches)?;
                }
            }
            "scopes" => {
                for scope in body["scopes"].as_array().into_iter().flatten().take(12) {
                    if matches!(
                        scope["presentationHint"].as_str(),
                        Some("locals" | "arguments")
                    ) || matches!(scope["name"].as_str(), Some("Locals" | "Arguments"))
                    {
                        session.send(
                            "variables",
                            json!({"variablesReference":scope["variablesReference"],"count":100}),
                        )?;
                    }
                }
            }
            "variables" => {
                let reference = request.args["variablesReference"].as_i64().unwrap_or(0);
                session.inspector.receive(reference, body);
            }
            "evaluate" => session.inspector.roots.push(Variable::new(
                format!(
                    "Watch  {} = {}",
                    request.args["expression"].as_str().unwrap_or("?"),
                    body["result"].as_str().unwrap_or("?")
                ),
                body,
            )),
            _ => {}
        }
        Ok(())
    }
}
impl Debugger {
    fn control(&mut self, action: DebugAction) -> Result<(), String> {
        use DebugAction::*;
        if action == Stop {
            self.session = None;
            self.status = "Stopped".into();
            return Ok(());
        }
        let session = self.session.as_mut().ok_or("Launch a program first.")?;
        if action == Pause {
            if session.phase != Phase::Running {
                return Err("The program is not running.".into());
            }
            return session.send("threads", json!({}));
        }
        if action == Watch {
            if session.phase == Phase::Paused && !session.frames.is_empty() {
                session.select(session.selected, &self.watches)?;
            }
            return Ok(());
        }
        let method = match action {
            Launch => "continue",
            Over => "next",
            Into => "stepIn",
            Out => "stepOut",
            _ => return Ok(()),
        };
        session.resume(method)?;
        self.status = "Running".into();
        Ok(())
    }
}

impl AppShell {
    pub(crate) fn debug_markers(&self) -> (Vec<usize>, Option<usize>) {
        let state = &self.ide.debugger;
        let Some(path) = self.path.as_ref() else {
            return Default::default();
        };
        let points = state
            .points
            .get(path)
            .into_iter()
            .flat_map(|g| g.keys())
            .map(|n| n - 1)
            .collect();
        let line = state
            .session
            .as_ref()
            .and_then(|s| s.frames.get(s.selected))
            .filter(|f| f.path.as_ref() == Some(path))
            .map(|f| f.line - 1);
        (points, line)
    }
    pub(crate) fn debug_arguments(&self) -> String {
        shell_words::join(&self.ide.debugger.options.args)
    }
    pub(crate) fn set_debug_arguments(&mut self, input: &str) -> bool {
        let state = &mut self.ide.debugger;
        match state.options.parse(input) {
            Ok(()) => {
                state.status = "Program arguments updated for the next launch.".into();
                true
            }
            Err(error) => {
                state.status = error;
                false
            }
        }
    }
    pub(crate) fn debug_action(
        &mut self,
        action: DebugAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use DebugAction::*;
        self.panel = Panel::Debug;
        self.panels_visible = true;
        cx.notify();
        let state = &mut self.ide.debugger;
        let result = match action {
            EditBreakpoint => {
                if self.systems_active || self.path.is_none() {
                    state.status = "Save the source file before setting breakpoints.".into();
                    return;
                }
                let view = self.editor.read(cx);
                state.edit_target = Some((
                    self.path.clone().unwrap(),
                    view.cursor().line + 1,
                    view.content_revision(),
                ));
                self.commands.bar = None;
                self.open_bar(commands::Bar::BreakpointRule, window, cx);
                return;
            }
            Arguments => {
                self.open_bar(commands::Bar::DebugArguments, window, cx);
                return;
            }
            StopOnEntry => {
                state.options.stop_on_entry = !state.options.stop_on_entry;
                state.status = if state.options.stop_on_entry {
                    "The next launch will pause at program entry.".into()
                } else {
                    "The next launch will run to a breakpoint or exit.".into()
                };
                Ok(())
            }
            Launch if !state.active() => {
                self.pick_program(window, cx);
                return;
            }
            Toggle if !self.systems_active => match self.path.as_ref() {
                Some(path) => state.toggle(path.clone(), self.editor.read(cx).cursor().line + 1),
                None => Err("Save the source file before setting breakpoints.".into()),
            },
            Watch if !self.systems_active => {
                let name = self.editor.read(cx).selected_identifier();
                if let Some(name) = name {
                    if let Some(i) = state.watches.iter().position(|s| *s == name) {
                        state.watches.remove(i);
                    } else if state.watches.len() < 12 {
                        state.watches.push(name);
                    } else {
                        state.status = "At most 12 watches.".into();
                        return;
                    }
                    if state.active() {
                        state.control(Watch)
                    } else {
                        Ok(())
                    }
                } else {
                    Err("Select a variable name in the editor first.".into())
                }
            }
            Watch | Toggle => Err("Switch to a text document first.".into()),
            other => state.control(other),
        };
        if let Err(error) = result {
            state.status = error;
        }
    }

    fn pick_program(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = self.ide.debugger.options.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose program".into()),
        });
        let folder = self.explorer_tree.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let path = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].clone(),
                Ok(Ok(None)) => return,
                error => {
                    let _ = this.update_in(cx, |s, _, cx| {
                        s.ide.debugger.status = format!("Cannot select program: {error:?}");
                        cx.notify();
                    });
                    return;
                }
            };
            let adapter = match Adapter::for_target(&path).executable() {
                Ok(tool)=>tool,
                Err(error)=>{
                    let _=this.update_in(cx,|s,_,cx|{
                        s.ide.debugger.status=error;
                        cx.notify();
                    });
                    return;
                }
            };
            let detail = format!(
                "{}\nAdapter  {}\n{}\nThis runs local code with your permissions in the program's directory. \
                Only launch a program you trust. Unsaved edits are not compiled.",
                path.display(),adapter.display(),
                options.describe()
            );
            let answer = this.update_in(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    "Debug this program?",
                    Some(&detail),
                    &[
                        PromptButton::Cancel("Cancel".into()),
                        PromptButton::Other("Launch".into()),
                    ],
                    cx,
                )
            });
            let Ok(answer) = answer else {
                return;
            };
            if matches!(answer.await, Ok(1)) {
                let _ = this.update_in(cx, |s, w, cx| {
                    if !s.ide.debugger.active() && s.explorer_tree.root == folder {
                        s.launch_approved_debugger(path, options, adapter, w, cx);
                    }
                });
            }
        })
        .detach();
    }
    fn launch_approved_debugger(
        &mut self,
        path: PathBuf,
        options: LaunchOptions,
        adapter: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.ide.debugger.launch_with(path, options, adapter) {
            Ok(()) => self.start_polling(window, cx),
            Err(error) => self.ide.debugger.status = error,
        }
        cx.notify();
    }
    pub(crate) fn debug_view(&self, cx: &mut Context<Self>) -> Div {
        use DebugAction::*;
        let state = &self.ide.debugger;
        let mut tools = bar().id("debug-toolbar").overflow_x_scroll();
        for (action, label) in [
            (
                Launch,
                if state.active() {
                    "Continue"
                } else {
                    "Launch…"
                },
            ),
            (Pause, "Pause"),
            (Over, "Over"),
            (Into, "Into"),
            (Out, "Out"),
            (Stop, "Stop"),
            (Toggle, "Breakpoint"),
            (EditBreakpoint, "Edit rule…"),
            (Watch, "Watch selection"),
        ] {
            tools = tools.child(
                button(label, label)
                    .on_click(cx.listener(move |s, _, w, cx| s.debug_action(action, w, cx))),
            );
        }
        let mut points = div()
            .id("breakpoints")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child("Breakpoints · F9");
        for (i, (path, line, label)) in state
            .points
            .iter()
            .flat_map(|(p, g)| g.iter().map(move |(line, label)| (p.clone(), *line, label)))
            .enumerate()
        {
            let label = label.label();
            let remove = path.clone();
            points = points.child(
                bar()
                    .child(button(("remove-bp", i), "×").on_click(cx.listener(
                        move |s, _, _, cx| {
                            if let Err(e) = s.ide.debugger.toggle(remove.clone(), line) {
                                s.ide.debugger.status = e;
                            }
                            cx.notify();
                        },
                    )))
                    .child(
                        button(
                            ("breakpoint", i),
                            format!(
                                "{}:{line} · {label}",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            ),
                        )
                        .truncate()
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.open_text_targets(vec![path.clone()], line, 1, w, cx)
                        })),
                    ),
            );
        }
        let mut frames = div()
            .id("debug-stack")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child("Call stack");
        let mut locals = div()
            .id("debug-locals")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child("Locals and watches");
        for (i, name) in state.watches.iter().enumerate() {
            locals = locals.child(button(("remove-watch", i), format!("×  {name}")).on_click(
                cx.listener(move |s, _, _, cx| {
                    let state = &mut s.ide.debugger;
                    if i < state.watches.len() {
                        state.watches.remove(i);
                        if state.active()
                            && let Err(e) = state.control(Watch)
                        {
                            state.status = e;
                        }
                        cx.notify();
                    }
                }),
            ));
        }
        if let Some(session) = &state.session {
            let epoch = session.epoch;
            for (i, (id, name)) in session.threads.iter().enumerate() {
                let id = *id;
                frames = frames.child(
                    button(("debug-thread", i), format!("Thread {id} · {name}"))
                        .when(id == session.thread, |b| b.bg(rgb(0x244f49)))
                        .truncate()
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let state = &mut s.ide.debugger;
                            if let Some(session) = state.session.as_mut()
                                && session.epoch == epoch
                            {
                                if let Err(error) = session.select_thread(id) {
                                    state.status = error;
                                }
                                cx.notify();
                            }
                        })),
                );
            }
            for (i, frame) in session.frames.iter().enumerate() {
                let path = frame.path.clone();
                let line = frame.line;
                frames = frames.child(
                    button(("frame", i), frame.label.clone())
                        .truncate()
                        .when(i == session.selected, |v| v.bg(rgb(0x30436a)))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let state = &mut s.ide.debugger;
                            if let Some(session) = &mut state.session
                                && session.epoch == epoch
                            {
                                if let Err(e) = session.select(i, &state.watches) {
                                    state.status = e;
                                }
                                if let Some(path) = &path
                                    && path.is_absolute()
                                {
                                    s.open_text_targets(vec![path.clone()], line, 1, w, cx);
                                }
                                cx.notify();
                            }
                        })),
                );
            }
            for (i, (label, handle)) in session.inspector.rows().into_iter().enumerate() {
                if let Some(reference) = handle {
                    locals =
                        locals.child(button(("variable", i), label).whitespace_normal().on_click(
                            cx.listener(move |s, _, _, cx| {
                                let state = &mut s.ide.debugger;
                                if let Some(session) = state.session.as_mut()
                                    && session.epoch == epoch
                                {
                                    if let Err(error) = session.expand(reference) {
                                        state.status = error;
                                    }
                                    cx.notify();
                                }
                            }),
                        ));
                } else {
                    locals = locals.child(div().whitespace_normal().child(label));
                }
            }
        }
        pane()
            .child(tools)
            .when(!state.active(), |v| {
                v.child(
                    bar()
                        .child(
                            button("edit-args", "Arguments…").on_click(
                                cx.listener(|s, _, w, cx| s.debug_action(Arguments, w, cx)),
                            ),
                        )
                        .child(
                            button(
                                "entry",
                                if state.options.stop_on_entry {
                                    "☑ Stop on entry"
                                } else {
                                    "☐ Stop on entry"
                                },
                            )
                            .on_click(
                                cx.listener(|s, _, w, cx| s.debug_action(StopOnEntry, w, cx)),
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(rgb(0x98a6b8))
                                .child(self.debug_arguments()),
                        ),
                )
            })
            .child(
                div()
                    .text_color(rgb(0x9abcf5))
                    .child(if state.status.is_empty() {
                        "Choose a trusted executable or Python script to launch.".into()
                    } else {
                        state.status.clone()
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(points)
                    .child(frames)
                    .child(locals),
            )
            .when(!state.output.is_empty(), |v| {
                v.child(
                    div()
                        .id("debug-log")
                        .max_h(px(65.))
                        .overflow_y_scroll()
                        .whitespace_normal()
                        .child(state.output.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn until(d: &mut Debugger, done: impl Fn(&Debugger) -> bool) {
        let start = Instant::now();
        while !done(d) {
            assert!(
                d.active() && start.elapsed() < Duration::from_secs(15),
                "{} {} {:?}",
                d.status,
                d.output,
                d.points
            );
            d.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[gpui::test]
    fn missing_approved_adapter_reports_path_and_preserves_state(cx: &mut gpui::TestAppContext) {
        let dir = crate::persistence::fixture();
        let target = dir.path().join("sample.py");
        let adapter = dir.path().join("missing-debugpy-adapter");
        fs::write(&target, "print(1)\n").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("unsaved");
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.ide.debugger.toggle(target.clone(), 1).unwrap();
                s.launch_approved_debugger(
                    target.clone(),
                    LaunchOptions::default(),
                    adapter.clone(),
                    window,
                    cx,
                );
                let d = &s.ide.debugger;
                assert!(!d.active() && !s.ide.polling);
                assert!(d.status.contains("unavailable"), "{}", d.status);
                assert!(
                    d.status.contains(&adapter.display().to_string()),
                    "{}",
                    d.status
                );
                assert!(d.points[&target].contains_key(&1));
                assert_eq!(s.editor.read(cx).text(), "unsaved");
                assert!(s.editor.read(cx).is_dirty());
            });
        });
    }
    #[test]
    #[ignore = "requires a local lldb-dap and permission to debug a child"]
    fn debug_two_files() {
        let dir = crate::persistence::fixture();
        let second = dir.path().join("second.c");
        let program = dir.path().join("program");
        fs::write(
            dir.path().join("main.c"),
            "int twice(int);\nint main(void) { return twice(5); }\n",
        )
        .unwrap();
        fs::write(
            &second,
            "int twice(int n) {\n int result = n * 2;\n return result;\n}\n",
        )
        .unwrap();
        assert!(
            std::process::Command::new("/usr/bin/cc")
                .current_dir(dir.path())
                .args(["-g", "-O0", "main.c", "second.c", "-o", "program"])
                .status()
                .unwrap()
                .success()
        );
        let mut d = Debugger::default();
        d.toggle(second.clone(), 2).unwrap();
        // Exercise the maximum number of files against the real adapter.
        for i in 0..63 {
            d.toggle(dir.path().join(format!("unused-{i}.c")), 1)
                .unwrap();
        }
        assert!(d.toggle(dir.path().join("one-too-many.c"), 1).is_err());
        d.watches.push("n".into());
        let missing = dir.path().join("missing-lldb-dap");
        let error = d
            .launch_with(program.clone(), LaunchOptions::default(), missing)
            .unwrap_err();
        assert!(error.contains("missing-lldb-dap"), "{error}");
        assert!(!d.active());
        // Retry on the same debugger with the real adapter and existing breakpoints.
        d.launch(program, LaunchOptions::default()).unwrap();
        until(&mut d, |d| {
            d.session
                .as_ref()
                .is_some_and(|s| s.inspector.roots.len() >= 2 && s.pending.is_empty())
        });
        let s = d.session.as_mut().unwrap();
        assert!(s.frames[1].label.contains("main"));
        assert!(
            d.points[&second][&2].status.starts_with("verified"),
            "{:?}",
            d.points
        );
        assert!(
            s.inspector
                .roots
                .iter()
                .any(|x| x.label.contains("n  =  5")),
            "{:?}",
            s.inspector.roots
        );
        assert!(
            s.inspector
                .roots
                .iter()
                .any(|x| x.label.contains("Watch  n = 5")),
            "{:?}",
            s.inspector.roots
        );
        s.resume("next").unwrap();
        until(&mut d, |d| {
            d.session
                .as_ref()
                .and_then(|s| s.frames.first())
                .is_some_and(|f| f.line == 3)
        });
        d.session.as_mut().unwrap().resume("continue").unwrap();
        until(&mut d, |d| !d.active());
        assert!(d.status.contains("10"), "{}", d.status);
    }
    #[test]
    #[ignore = "requires lldb-dap and local child debugging"]
    fn pause_running_program_and_stop_it() {
        let dir = crate::persistence::fixture();
        let source = dir.path().join("sleep.c");
        let program = dir.path().join("sleeper");
        fs::write(
            &source,
            "#include <unistd.h>\n#include <stdio.h>\nint main(void) { fclose(fopen(\"ready\", \"w\")); sleep(15); return 0; }\n",
        )
        .unwrap();
        assert!(
            std::process::Command::new("/usr/bin/cc")
                .current_dir(dir.path())
                .args(["-g", "sleep.c", "-o", "sleeper"])
                .status()
                .unwrap()
                .success()
        );
        let mut d = Debugger::default();
        let missing = dir.path().join("missing.c");
        d.toggle(missing.clone(), 111).unwrap();
        d.launch(program, LaunchOptions::default()).unwrap();
        until(&mut d, |d| {
            d.session.as_ref().is_some_and(|s| {
                s.phase == Phase::Running
                    && s.pending.is_empty()
                    && dir.path().join("ready").exists()
            })
        });
        assert!(!d.points[&missing][&111].status.starts_with("verified"));
        d.control(DebugAction::Pause).unwrap();
        until(&mut d, |d| {
            d.session.as_ref().is_some_and(|s| !s.frames.is_empty())
        });
        assert!(
            d.session
                .as_ref()
                .unwrap()
                .frames
                .iter()
                .any(|f| f.label.contains("main"))
        );
        d.control(DebugAction::Stop).unwrap();
        assert!(d.session.is_none());
    }
    #[gpui::test]
    fn breakpoint_and_watch_commands_need_no_process(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|_, cx| shell.update(cx, |s, _| s.path = Some("/tmp/test.c".into())));
        cx.simulate_input("answer");
        cx.simulate_keystrokes("secondary-a");
        cx.dispatch_action(WatchSelection);
        cx.dispatch_action(ToggleBreakpoint);
        cx.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.debug_markers(), (vec![0], None));
            assert_eq!(s.ide.debugger.watches, ["answer"]);
            assert!(!s.ide.debugger.active());
        });
        cx.dispatch_action(ToggleBreakpoint);
        cx.update(|_, cx| assert!(shell.read(cx).debug_markers().0.is_empty()));
    }

    #[test]
    fn invalid_launch_arguments_preserve_previous_options() {
        let mut options = LaunchOptions::default();
        options.parse(r#"one "two three" '' '$HOME' "#).unwrap();
        assert_eq!(options.args, ["one", "two three", "", "$HOME"]);
        for bad in [
            "'unclosed".into(),
            "bad\0value".into(),
            "x ".repeat(129),
            "x".repeat(4097),
        ] {
            assert!(options.parse(&bad).is_err());
            assert_eq!(options.args.len(), 4);
        }
        let mut again = LaunchOptions::default();
        again.parse(&shell_words::join(&options.args)).unwrap();
        assert_eq!(options.args, again.args);
        options.parse("").unwrap();
        assert!(options.args.is_empty());
    }

    #[test]
    #[ignore = "requires lldb-dap and local child debugging"]
    fn stop_at_entry_and_forward_literal_arguments() {
        let dir = crate::persistence::fixture();
        let program = dir.path().join("args");
        fs::write(
            dir.path().join("args.c"),
            r#"#include <stdio.h>
int main(int argc, char **argv) {
    FILE *f = fopen("received", "w");
    if (!f) return 1;
    for (int i=1;i<argc;++i) fprintf(f, "<%s>\n", argv[i]);
    return fclose(f);
}"#,
        )
        .unwrap();
        assert!(
            std::process::Command::new("/usr/bin/cc")
                .current_dir(dir.path())
                .args(["-g", "-O0", "args.c", "-o", "args"])
                .status()
                .unwrap()
                .success()
        );
        let mut d = Debugger::default();
        let mut options = LaunchOptions {
            stop_on_entry: true,
            ..Default::default()
        };
        options
            .parse(r#""two words" 'λ' '$HOME' '*.c' ''"#)
            .unwrap();
        d.launch(program, options).unwrap();
        until(&mut d, |d| {
            d.session
                .as_ref()
                .is_some_and(|s| s.phase == Phase::Paused && s.pending.is_empty())
        });
        let output = dir.path().join("received");
        assert!(!output.exists());
        d.control(DebugAction::Launch).unwrap();
        until(&mut d, |d| !d.active());
        assert_eq!(
            fs::read_to_string(output).unwrap(),
            "<two words>\n<λ>\n<$HOME>\n<*.c>\n<>\n"
        );
    }

    #[gpui::test]
    fn launch_settings_apply_without_editing_the_source(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("source");
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.debug_action(DebugAction::StopOnEntry, w, cx);
                s.debug_action(DebugAction::Arguments, w, cx);
            })
        });
        cx.simulate_input("--test 'two words'");
        cx.simulate_keystrokes("enter");
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(s.commands.bar.is_none());
                assert!(s.ide.debugger.options.stop_on_entry);
                assert_eq!(s.ide.debugger.options.args, ["--test", "two words"]);
                s.debug_action(DebugAction::Arguments, w, cx);
            })
        });
        cx.simulate_input("discard");
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.editor.read(cx).text(), "source");
            assert_eq!(s.ide.debugger.options.args, ["--test", "two words"]);
            assert!(!s.ide.debugger.active());
        });
    }

    #[test]
    #[ignore = "requires debugpy-adapter"]
    fn python_breaks_in_an_import_and_inspects_its_caller() {
        let dir = crate::persistence::fixture();
        let main = dir.path().join("main.py");
        let helper = dir.path().join("helper.py");
        std::fs::write(
            &main,
            "import sys\nfrom helper import double\nprint(double(int(sys.argv[1])))\n",
        )
        .unwrap();
        std::fs::write(
            &helper,
            "def double(n):\n    result = n * 2\n    return result\n",
        )
        .unwrap();
        let mut d = Debugger::default();
        d.toggle(helper.clone(), 2).unwrap();
        d.watches.push("n".into());
        d.launch(
            main.clone(),
            LaunchOptions {
                args: vec!["21".into()],
                ..Default::default()
            },
        )
        .unwrap();
        until(&mut d, |d| {
            d.session
                .as_ref()
                .is_some_and(|s| s.phase == Phase::Paused && s.pending.is_empty())
        });
        let s = d.session.as_mut().unwrap();
        assert_eq!(s.frames[0].path.as_ref(), Some(&helper));
        assert_eq!(s.frames[1].path.as_ref(), Some(&main));
        assert!(
            s.inspector
                .roots
                .iter()
                .any(|x| x.label.contains("Watch  n = 21")),
            "{:?}",
            s.inspector.roots
        );
        s.resume("next").unwrap();
        until(&mut d, |d| {
            d.session.as_ref().is_some_and(|s| {
                s.frames.first().is_some_and(|f| f.line == 3) && s.pending.is_empty()
            })
        });
        assert!(
            d.session
                .as_ref()
                .unwrap()
                .inspector
                .roots
                .iter()
                .any(|x| x.label.contains("result  =  42"))
        );
        d.control(DebugAction::Launch).unwrap();
        until(&mut d, |d| !d.active());
        assert!(d.output.contains("42"), "{} {}", d.status, d.output);
    }

    #[test]
    #[ignore = "requires debugpy-adapter"]
    fn python_logpoint_condition_and_hit_count() {
        let dir = crate::persistence::fixture();
        let main = dir.path().join("loop.py");
        fs::write(
            &main,
            "for i in range(4):\n    x = i\n    y = x\n    z = y\n",
        )
        .unwrap();
        let mut d = Debugger::default();
        for (line, rule) in [(2, "log index {i}"), (3, "if i == 2"), (4, "hit 4")] {
            d.set_rule(
                main.clone(),
                line,
                Some(breakpoints::Rule::parse(rule).unwrap()),
            )
            .unwrap();
        }
        d.launch(main, LaunchOptions::default()).unwrap();
        for (line, value) in [(3, 2), (4, 3)] {
            until(&mut d, |d| {
                d.session
                    .as_ref()
                    .is_some_and(|s| s.phase == Phase::Paused && s.pending.is_empty())
            });
            let s = d.session.as_mut().unwrap();
            assert_eq!(s.frames[0].line, line);
            assert!(
                s.inspector
                    .roots
                    .iter()
                    .any(|v| v.label.contains(&format!("i  =  {value}"))),
                "{:?}",
                s.inspector.roots
            );
            assert!(d.output.contains(&format!("index {value}")), "{}", d.output);
            d.control(DebugAction::Launch).unwrap();
        }
        until(&mut d, |d| !d.active());
    }

    #[test]
    #[ignore = "requires debugpy-adapter"]
    fn python_switches_threads_and_expands_nested_values() {
        let dir = crate::persistence::fixture();
        let path = dir.path().join("threads.py");
        fs::write(&path,"import threading\nready=threading.Event()\ndone=threading.Event()\ndef work():\n    ready.set()\n    done.wait(15)\nt=threading.Thread(target=work, name='worker')\nt.start()\nready.wait()\nitem={'values':[17, 42]}\ndone.set()\nt.join()\n").unwrap();
        let mut d = Debugger::default();
        d.toggle(path.clone(), 11).unwrap();
        d.launch(path, LaunchOptions::default()).unwrap();
        let settled = |d: &Debugger| {
            d.session
                .as_ref()
                .is_some_and(|s| s.phase == Phase::Paused && s.pending.is_empty())
        };
        until(&mut d, settled);
        let s = d.session.as_mut().unwrap();
        let main = s.thread;
        let worker = s
            .threads
            .iter()
            .find(|(_, n)| n.contains("worker"))
            .expect("worker thread")
            .0;
        let item = s
            .inspector
            .roots
            .iter()
            .find(|v| v.label.starts_with("item "))
            .unwrap()
            .reference;
        s.expand(item).unwrap();
        until(&mut d, settled);
        let s = d.session.as_mut().unwrap();
        let list = s
            .inspector
            .rows()
            .into_iter()
            .find(|(text, _)| text.contains("'values'  ="))
            .unwrap()
            .1
            .unwrap();
        s.expand(list).unwrap();
        until(&mut d, settled);
        let s = d.session.as_mut().unwrap();
        assert!(
            s.inspector
                .rows()
                .iter()
                .any(|(label, _)| label.contains("1  =  42")),
            "{:?}",
            s.inspector.rows()
        );
        // Deliver an old reply after switching threads, before polling the
        // new stack. Debug adapters can reuse references across stops.
        let late = s.next;
        s.send("variables", json!({"variablesReference":item}))
            .unwrap();
        s.select_thread(worker).unwrap();
        d.handle(json!({
            "type":"response", "request_seq":late, "success":true,
            "body":{"variables":[{"name":"stale","value":"42"}]}
        }))
        .unwrap();
        assert!(d.session.as_ref().unwrap().inspector.rows().is_empty());
        until(&mut d, settled);
        let s = d.session.as_mut().unwrap();
        assert!(s.frames.iter().any(|frame| frame.label.contains("work")));
        s.select_thread(main).unwrap();
        until(&mut d, settled);
        assert_eq!(d.session.as_ref().unwrap().frames[0].line, 11);
        d.control(DebugAction::Launch).unwrap();
        until(&mut d, |d| !d.active());
    }
}
