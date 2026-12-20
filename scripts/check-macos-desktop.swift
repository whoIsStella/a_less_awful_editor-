// Run with swift scripts/check-macos-desktop.swift from the checkout root.
// Observe only the launched process using public WindowServer metadata.
// No accessibility or screen recording permission is needed.
import AppKit
import Foundation
import CoreGraphics

enum CheckError: Error { case windowMissing, startupFailed, shutdownFailed, changedFile }

func hasWindow(_ pid: pid_t) -> Bool {
    let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
    guard let windows = info as? [[String: Any]] else { return false }
    return windows.contains { window in
        guard window[kCGWindowOwnerPID as String] as? Int32 == pid,
              window[kCGWindowLayer as String] as? Int == 0,
              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let width = bounds["Width"] as? Double, let height = bounds["Height"] as? Double else { return false }
        return width > 200 && height > 100
    }
}

func checkDesktop() throws {
    let fs = FileManager.default
    let root = fs.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent(UUID().uuidString)
    try fs.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? fs.removeItem(at: root) }
    let file = root.appendingPathComponent("native window λ.txt")
    let original = Data("Hello 🦀\n".utf8)
    try original.write(to: file)
    let app = Process()
    app.executableURL = URL(fileURLWithPath: fs.currentDirectoryPath).appendingPathComponent("target/debug/a-less-awful-editor")
    app.arguments = ["--text", file.path]
    try app.run()
    defer { if app.isRunning { app.terminate() } }
    for _ in 0..<150 {
        guard app.isRunning else { throw CheckError.startupFailed }
        if hasWindow(app.processIdentifier) { break }
        Thread.sleep(forTimeInterval: 0.2)
    }
    guard hasWindow(app.processIdentifier) else { throw CheckError.windowMissing }
    Thread.sleep(forTimeInterval: 1)
    guard app.isRunning, hasWindow(app.processIdentifier) else { throw CheckError.startupFailed }
    guard let running = NSRunningApplication(processIdentifier: app.processIdentifier),
          running.terminate() else { throw CheckError.shutdownFailed }
    for _ in 0..<75 where app.isRunning { Thread.sleep(forTimeInterval: 0.2) }
    guard !app.isRunning, app.terminationStatus == 0 else { throw CheckError.shutdownFailed }
    guard try Data(contentsOf: file) == original else { throw CheckError.changedFile }
    print("Native macOS window, termination and UTF-8 file preservation passed.")
}
try checkDesktop()
