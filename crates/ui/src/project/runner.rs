//! CMake builds use saved files only. Discovery and selected reruns are
//! bound to the same root, build directory and configuration.
use super::process;
use regex::Regex;
use std::{
    collections::HashSet,
    fmt::Write,
    path::{Path, PathBuf},
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Build,
    TestAll,
    Test(String),
}

impl Action {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Build => "Build".into(),
            Self::TestAll => "Test all".into(),
            Self::Test(name) => format!("Test {name}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

#[derive(Default)]
pub(crate) struct Report {
    pub success: bool,
    pub log: String,
    pub diagnostics: Vec<Diagnostic>,
    pub tests: Vec<String>,
    pub failed: HashSet<String>,
    pub summary: String,
}

const MAX_DIAGNOSTICS: usize = 256;
const MAX_TESTS: usize = 4096;

fn source_path(root: &Path, name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    // A diagnostic is a navigation hint, never authority to open an
    // arbitrary path. Reject ambiguous source/build-relative spellings.
    let canonical = root.canonicalize().ok()?;
    let mut found = None;
    for base in [root.join("build"), root.to_owned()] {
        let candidate = base.join(path);
        let Ok(real) = candidate.canonicalize() else {
            continue;
        };
        let Ok(relative) = real.strip_prefix(&canonical) else {
            continue;
        };
        if !real.is_file() {
            continue;
        }
        // Preserve the root spelling already used for the editor tabs.
        let real = root.join(relative);
        if found.as_ref().is_some_and(|prior| prior != &real) {
            return None;
        }
        found = Some(real);
        if path.is_absolute() {
            break;
        }
    }
    found
}

fn diagnostics(root: &Path, text: &str, out: &mut Vec<Diagnostic>) {
    static UNIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(.+?):([0-9]+)(?::([0-9]+))?:\s*((?:fatal error|error|warning|note):.*)$")
            .unwrap()
    });
    static MSVC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(.+)\(([0-9]+)(?:,([0-9]+))?\)\s*:\s*((?:fatal error|error|warning|note)\b.*)$",
        )
        .unwrap()
    });
    static COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[mK]").unwrap());
    for raw in text.lines().filter(|line| line.len() <= 8192) {
        if out.len() == MAX_DIAGNOSTICS {
            break;
        }
        let line = COLOR.replace_all(raw.trim(), "");
        let Some(m) = UNIX.captures(&line).or_else(|| MSVC.captures(&line)) else {
            continue;
        };
        let Some(path) = source_path(root, m[1].trim()) else {
            continue;
        };
        let Ok(line) = m[2].parse::<u32>() else {
            continue;
        };
        let column = m
            .get(3)
            .and_then(|v| v.as_str().parse::<u32>().ok())
            .unwrap_or(1);
        if line == 0 {
            continue;
        }
        let diagnostic = Diagnostic {
            path,
            line: line as usize,
            column: column.max(1) as usize,
            message: m[4].chars().take(512).collect(),
        };
        if !out.contains(&diagnostic) {
            out.push(diagnostic);
        }
    }
}

fn parse_tests(json: &str) -> Result<Vec<String>, String> {
    let data: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("Invalid CTest discovery response ({e})"))?;
    let entries = data["tests"].as_array().ok_or("Missing CTest test list")?;
    if entries.len() > MAX_TESTS {
        return Err(format!(
            "More than {MAX_TESTS} test cases. Narrow the build."
        ));
    }
    let mut names = HashSet::new();
    entries
        .iter()
        .map(|entry| {
            let name = entry["name"].as_str().ok_or("Missing CTest case name")?;
            if name.is_empty()
                || name.len() > 512
                || name.chars().any(char::is_control)
                || !names.insert(name)
            {
                return Err("Ambiguous or invalid CTest case name".into());
            }
            Ok(name.to_owned())
        })
        .collect()
}

fn failed_tests(output: &str, known: &[String]) -> HashSet<String> {
    let Some((_, summary)) = output.rsplit_once("The following tests FAILED:") else {
        return HashSet::new();
    };
    summary
        .lines()
        .filter_map(|line| {
            let (number, entry) = line.trim().split_once(" - ")?;
            number.parse::<u32>().ok()?;
            let (name, _) = entry.rsplit_once(" (")?;
            known.iter().find(|test| test.as_str() == name).cloned()
        })
        .collect()
}

fn check_project(root: &Path) -> Result<(), String> {
    if !root.join("CMakeLists.txt").is_file() {
        return Err("Open a folder containing CMakeLists.txt.".into());
    }
    for path in [root.join("build"), root.join("build/CMakeCache.txt")] {
        if path.is_symlink() {
            return Err(format!("Refusing a linked build path: {}", path.display()));
        }
    }
    if root.join("build").exists() && !root.join("build").is_dir() {
        return Err("The build path is not a directory.".into());
    }
    Ok(())
}

struct Workflow<'a> {
    root: &'a Path,
    cancel: &'a AtomicBool,
    report: Report,
}

impl Workflow<'_> {
    fn step(&mut self, program: &str, args: &[&str], discovery: bool) -> Result<String, String> {
        let args: Vec<_> = args.iter().map(|s| (*s).to_owned()).collect();
        let shown = args
            .iter()
            .map(|arg| {
                if arg.chars().any(char::is_whitespace) {
                    format!("{arg:?}")
                } else {
                    arg.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let log = &mut self.report.log;
        let _ = writeln!(log, "\n$ {program} {shown}");
        let output = process::run(self.root, program, &args, self.cancel)?;
        let status = output
            .code
            .map_or_else(|| "signal".into(), |code| code.to_string());
        let _ = writeln!(log, "Exit {status}");
        if output.truncated {
            log.push_str("[Only the tail of the command output is available]\n");
        }
        if !output.stdout.is_empty() && (!discovery || !output.success) {
            let _ = writeln!(log, "stdout\n{}", output.stdout.trim_end());
        }
        if !output.stderr.is_empty() {
            let _ = writeln!(log, "stderr\n{}", output.stderr.trim_end());
        }
        if program == "cmake" {
            for stream in [&output.stderr, &output.stdout] {
                diagnostics(self.root, stream, &mut self.report.diagnostics);
            }
        }
        if !output.success {
            if program == "ctest" && !discovery {
                self.report.failed = failed_tests(&output.stdout, &self.report.tests);
            }
            return Err(format!("{program} exited with {status}"));
        }
        if discovery && output.truncated {
            return Err("Incomplete CTest discovery response".into());
        }
        Ok(output.stdout)
    }

    fn execute(&mut self, action: &Action) -> Result<(), String> {
        check_project(self.root)?;
        self.step("cmake", &["-S", ".", "-B", "build"], false)?;
        self.step("cmake", &["--build", "build", "--config", "Debug"], false)?;
        let mut args = vec!["--test-dir", "build", "-C", "Debug", "--show-only=json-v1"];
        let json = self.step("ctest", &args, true)?;
        self.report.tests = parse_tests(&json).inspect_err(|_| {
            let _ = writeln!(self.report.log, "{json}");
        })?;
        let _ = writeln!(
            self.report.log,
            "Discovered {} tests.",
            self.report.tests.len()
        );
        if *action == Action::Build {
            return Ok(());
        }
        if self.report.tests.is_empty() {
            return Err("No tests were discovered.".into());
        }
        let pattern;
        if let Action::Test(name) = action {
            if !self.report.tests.contains(name) {
                return Err(format!("The test {name} no longer exists."));
            }
            pattern = format!("^{}$", regex::escape(name));
            args.extend(["-R", &pattern]);
            // CTest can implicitly add fixture setup/cleanup tests. Never
            // claim a single test run if selection would include others.
            let selected = parse_tests(&self.step("ctest", &args, true)?)?;
            if selected.len() != 1 || &selected[0] != name {
                return Err(
                    "CTest could not isolate this test. Use Test all to run its fixtures.".into(),
                );
            }
        }
        args.retain(|arg| *arg != "--show-only=json-v1");
        args.extend(["--verbose", "--output-on-failure", "--no-tests=error"]);
        self.step("ctest", &args, false)?;
        Ok(())
    }
}

pub(super) fn execute(root: &Path, action: &Action, cancel: &AtomicBool) -> Report {
    let mut flow = Workflow {
        root,
        cancel,
        report: Report::default(),
    };
    let _ = writeln!(
        flow.report.log,
        "{} · {}\nUsing saved files on disk.",
        action.label(),
        root.display()
    );
    let result = flow.execute(action);
    let mut report = flow.report;
    report.summary = if cancel.load(Ordering::Acquire) {
        "Cancelled".into()
    } else if let Err(error) = result {
        let _ = writeln!(report.log, "{error}");
        format!("{} failed · {error}", action.label())
    } else {
        report.success = true;
        format!("{} passed", action.label())
    };
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn diagnostics_only_link_unambiguous_workspace_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("source files");
        fs::create_dir_all(root.join("build")).unwrap();
        let src = root.join("two words.c");
        fs::write(&src, "source").unwrap();
        fs::write(temp.path().join("other.c"), "unrelated").unwrap();
        let mut out = vec![];
        diagnostics(
            &root,
            &format!(
                "{}:4:12: \x1b[31merror:\x1b[0m undeclared\n../two words.c:7: warning: missing return\ntwo words.c(8,5): error C2065: invalid\n../../other.c:1:3: error: outside",
                src.display()
            ),
            &mut out,
        );
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|d| d.path == src));
        assert_eq!(
            out.iter().map(|d| (d.line, d.column)).collect::<Vec<_>>(),
            [(4, 12), (7, 1), (8, 5)]
        );
        fs::write(root.join("build/two words.c"), "generated").unwrap();
        assert!(source_path(&root, "two words.c").is_none());
    }

    #[test]
    fn discovery_requires_unambiguous_test_names() {
        let names = ["arithmetic".to_string(), "arithmetic_extra".to_string()];
        let failed = failed_tests(
            "The following tests FAILED:\n    1 - arithmetic (Failed)\n",
            &names,
        );
        assert_eq!(failed, HashSet::from(["arithmetic".to_string()]));
        assert!(parse_tests("bad json").is_err());
        assert!(parse_tests(r#"{"tests":[{"name":"a"},{"name":"a"}]}"#).is_err());
        assert!(parse_tests(r#"{"tests":[{"name":""}]}"#).is_err());
        assert_eq!(
            parse_tests(r#"{"tests":[{"name":"a+b [quick]"}]}"#).unwrap(),
            ["a+b [quick]"]
        );
    }

    #[test]
    fn a_missing_project_does_not_create_a_build_directory() {
        let dir = tempfile::tempdir().unwrap();
        let report = execute(dir.path(), &Action::Build, &AtomicBool::new(false));
        assert!(!report.success);
        assert!(report.log.contains("CMakeLists.txt"));
        assert!(!dir.path().join("build").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_build_directory_is_rejected_before_configuring() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("CMakeLists.txt"), "").unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("build")).unwrap();
        assert!(check_project(dir.path()).unwrap_err().contains("linked"));
    }
}
