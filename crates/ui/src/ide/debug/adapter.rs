//! Pick the adapter before prompting. Launch exactly the program and adapter
//! shown to the user. Never read project-supplied DAP configurations.
use super::*;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Adapter {
    Lldb,
    Python,
}
impl Adapter {
    pub(super) fn for_target(path: &Path) -> Self {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("py") || e.eq_ignore_ascii_case("pyw"))
        {
            Self::Python
        } else {
            Self::Lldb
        }
    }
    pub(super) fn executable(self) -> Result<PathBuf, String> {
        match self {
            Self::Lldb => executable("ALE_LLDB_DAP", "lldb-dap"),
            Self::Python => executable("ALE_DEBUGPY", "debugpy-adapter"),
        }
    }
    pub(super) fn initialize(self) -> Value {
        json!({
            "adapterID": match self {Self::Lldb=>"lldb",Self::Python=>"debugpy"},
            "clientID":"ale","pathFormat":"path","linesStartAt1":true,"columnsStartAt1":true,
            "supportsRunInTerminalRequest":false,"supportsVariableType":true,
        })
    }
    pub(super) fn launch(self, program: &Path, options: &LaunchOptions) -> Value {
        match self {
            Self::Lldb => json!({
                "program":program, "cwd":program.parent(),
                "args":options.args, "stopOnEntry":options.stop_on_entry,
                "shellExpandArguments":false, "disableASLR":false,
                "initCommands":["settings set target.disable-aslr false"]
            }),
            Self::Python => json!({
                "type":"debugpy","request":"launch", "name":"Python",
                "program":program, "cwd":program.parent(),
                "args":options.args, "stopOnEntry":options.stop_on_entry,
                "console":"internalConsole", "redirectOutput":true,
                "justMyCode":true, "subProcess":false,
            }),
        }
    }
}
