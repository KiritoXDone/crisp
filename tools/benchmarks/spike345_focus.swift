// Observe only the signed benchmark bundle, outside its own event loop.
import AppKit

let path = URL(fileURLWithPath: CommandLine.arguments[1]).standardizedFileURL
let workspace = NSWorkspace.shared
let center = workspace.notificationCenter
var activations = 0
var regular = Set<pid_t>()
var seen = Set<pid_t>()
var finished = false
let observer = center.addObserver(forName: NSWorkspace.didActivateApplicationNotification,
                                  object: nil, queue: .main) { note in
    if let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication,
       app.executableURL?.standardizedFileURL == path {
        activations += 1
    }
}
FileHandle.standardInput.readabilityHandler = { handle in
    _ = handle.availableData
    DispatchQueue.main.async { finished = true }
}
print("watching")
fflush(stdout)
while !finished {
    RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.002))
    for app in workspace.runningApplications where app.executableURL?.standardizedFileURL == path {
        if seen.insert(app.processIdentifier).inserted {
            print("observed \(app.processIdentifier)")
            fflush(stdout)
        }
        if app.activationPolicy == .regular { regular.insert(app.processIdentifier) }
    }
}
center.removeObserver(observer)
print("seen=\(seen.count) activations=\(activations) regular_policy=\(regular.count)")
