// Run only on the clean installation runner. Observe window metadata for the
// new process, without screen capture, assistive access or a test IPC bridge.
import AppKit
import CoreGraphics
import Darwin
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("Desktop launch failed: \(message)\n".utf8))
    exit(1)
}

func hasMainWindow(_ pid: pid_t) -> Bool {
    guard let windows = CGWindowListCopyWindowInfo(
        [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID
    ) as? [[String: Any]] else { return false }
    return windows.contains { window in
        guard let owner = window[kCGWindowOwnerPID as String] as? NSNumber,
              owner.int32Value == pid,
              let layer = window[kCGWindowLayer as String] as? NSNumber,
              layer.intValue == 0,
              let bounds = window[kCGWindowBounds as String] as? [String: NSNumber],
              let width = bounds["Width"], let height = bounds["Height"]
        else { return false }
        return width.intValue >= 880 && height.intValue >= 640
    }
}

guard CommandLine.arguments.count == 3 else { fail("expected app and private home") }
// Foundation can present /private/tmp as /tmp for both Bundle and AppKit.
let app = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
    .resolvingSymlinksInPath()
let home = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
guard let bundle = Bundle(url: app),
      bundle.bundleIdentifier == "com.obscuritylabs.colossus.desktop",
      let executable = bundle.executableURL,
      executable.resolvingSymlinksInPath().deletingLastPathComponent().path ==
        app.appendingPathComponent("Contents/MacOS").path
else { fail("unexpected app bundle or executable") }

let child = Process()
child.executableURL = executable
child.currentDirectoryURL = home
child.environment = [
    "HOME": home.path,
    "COLOSSUS_HOME": home.appendingPathComponent(".colossus").path,
    "TMPDIR": NSTemporaryDirectory(),
    "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
]
do {
    try child.run()
} catch {
    fail("could not start the signed executable (\(error))")
}

func exitDescription() -> String {
    let reason = child.terminationReason == .exit ? "exit" : "signal"
    return "\(reason) \(child.terminationStatus)"
}

// Bound each transition independently. An early exit, including a crash,
// must report its actual status instead of waiting for a launch timeout.
func observeProcess(_ phase: String, until ready: () -> Bool = { false }) {
    let deadline = ProcessInfo.processInfo.systemUptime + 45
    while child.isRunning {
        if ready() { return }
        if ProcessInfo.processInfo.systemUptime >= deadline {
            let killed = kill(child.processIdentifier, SIGKILL) == 0
            guard killed || errno == ESRCH else {
                fail("\(phase) timed out, could not stop the process (errno \(errno))")
            }
            child.waitUntilExit()
            if killed && child.terminationReason == .uncaughtSignal && child.terminationStatus == SIGKILL {
                fail("\(phase) timed out (\(exitDescription()))")
            }
            break
        }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
    }
}

let pid = child.processIdentifier
var runningDesktop: NSRunningApplication?
observeProcess("startup") {
    guard let candidate = NSRunningApplication(processIdentifier: pid),
          candidate.isFinishedLaunching,
          candidate.bundleURL?.resolvingSymlinksInPath().path == app.path,
          hasMainWindow(pid)
    else { return false }
    runningDesktop = candidate
    return true
}
guard child.isRunning else { fail("startup ended with \(exitDescription())") }
guard let desktop = runningDesktop else { fail("missing Desktop process") }
_ = desktop.terminate()
observeProcess("shutdown")
guard child.terminationReason == .exit && child.terminationStatus == 0 else {
    fail("shutdown ended with \(exitDescription())")
}
print("Signed Desktop opened its main window and exited cleanly.")
