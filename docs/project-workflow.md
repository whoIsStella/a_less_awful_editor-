# Build, diagnose and rerun a test

Open the folder containing **CMakeLists.txt**. Install CMake and CTest 3.20
or later, a native build tool and a compiler on your PATH. The example uses C.
On Windows, launch the editor from a configured developer environment.

## Run a build

Save the files you want to compile. The editor uses files on disk and leaves
unsaved tabs alone. Opening a folder runs no commands. **Build → Build Project**
(Ctrl+Shift+B, Command+Shift+B on macOS) asks for approval before the first
run. Builds and tests execute local project code with your permissions.
Approve only trusted folders. Changing folders clears approval and results.

The **Build** panel shows the commands, exit status and output. It uses the
folder's `build` directory and the Debug configuration for multi-configuration
generators. CMake reuses the existing generator and cache. Use a separate
project copy if you need to keep an existing build tree untouched.

- Click a compiler message in **Diagnostics** or press F8 to jump to the next
  location. The editor reuses open tabs. It never overwrites the buffer.
- Choose **Test all** to configure, build and run the suite. Choose a row in
  **Tests** to rebuild and run just that named test. Discovery checks the
  selection again. A removed test or a test requiring extra fixture cases
  will stop the single-test action.
- **Output** holds the latest commands and output. **Last failure** keeps the
  last unsuccessful run after a later success. **Cancel** stops the current
  job. Switching folders also cancels the job and ignores late responses.

## Try the workflow

Use a disposable copy of [the calculator project](../examples/project-workflow).
Keep an unsaved note in another tab.

1. Open the copied folder. Leave `arithmetic.c` closed.
2. Open Workspace Search with Ctrl+Shift+F. With regex off, search for
   `left + right` and set the replacement to `missing_sum`.
3. Choose **Preview**, check the one change, then **Apply**. Switch to
   `arithmetic.c` and save only that tab.
4. Build. Click the undeclared identifier on line 4. Replace it with
   `left - right`, save and choose **Test all**.
5. Check that `arithmetic` fails and `arithmetic_extra` passes. Restore
   `left + right` and save. Click **Rerun arithmetic**.
6. Check **Output** for one passing test. **Last failure** still contains
   the earlier failure. The note should still have its unsaved text.

## Limits

The parser links GCC, Clang and MSVC-style file positions inside the project.
Ambiguous paths stay in the output. Compiler columns can differ from editor
columns with tabs and non-ASCII text. Rebuild after edits to refresh positions.
The panel keeps up to 256 distinct diagnostics and lists up to 4,096 tests.
A command has five minutes. The log retains the last MiB from each stream per
command. A truncated discovery response stops the run. On Unix, cancellation
targets the command's process group. On Windows, a subprocess may outlive the
direct child. Detached processes are outside the editor's control.

The Linux live checks in [check-ide.sh](../scripts/check-ide.sh) run this
workflow on a temporary copy and verify the dirty tab and exact saved bytes.
