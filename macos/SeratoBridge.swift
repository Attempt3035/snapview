import AppKit
import ApplicationServices

// LaunchServices gives this helper its own permission identity. Only send
// events to Serato, never to the system-wide event stream.
let bundleID = "com.serato.seratodj"
let args = Array(CommandLine.arguments.dropFirst())
func finish(_ message: String) -> Never {
    print(message)
    exit(0)
}
guard let target = NSRunningApplication.runningApplications(withBundleIdentifier: bundleID).first else {
    finish("Serato DJ Pro is closed")
}
guard #available(macOS 27.3, *) else {
    finish("Scoped Serato access requires macOS 27.3 or newer")
}
let options: [String: Any] = [
    kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: args.first == "authorize",
    kAXTrustedCheckOptionTargetBundleIdentifier as String: bundleID
]
guard AXIsProcessTrustedWithOptions(options as CFDictionary) else {
    finish("Grant Snapview Serato Bridge access to Serato DJ Pro in Settings → Serato")
}
let pid = target.processIdentifier
func key(_ code: CGKeyCode, flags: CGEventFlags = [], text: String? = nil) {
    for down in [true, false] {
        guard !target.isTerminated,
              let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)
        else { finish("Serato unavailable") }
        event.flags = flags
        if let text {
            let units = Array(text.utf16)
            event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        }
        event.postToPid(pid)
    }
}

switch args.first {
case "authorize", "check":
    break
case "search" where args.count == 2:
    let query = args[1]
    guard !query.isEmpty, query.utf16.count <= 255,
          query.rangeOfCharacter(from: .controlCharacters) == nil else {
        finish("Unsupported filename")
    }
    key(3, flags: .maskControl)  // Control-F
    usleep(65_000)
    key(0, flags: .maskCommand)  // Select previous search text
    usleep(20_000)
    // A text event avoids changing the user's clipboard.
    key(0xff, text: query)
case "confirm" where args.count == 2 && args[1] == String(pid):
    key(36) // Return, only after snapview verifies the result
default:
    finish("Invalid Serato request")
}
finish("ok \(pid)")
