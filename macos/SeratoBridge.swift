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
let source = CGEventSource(stateID: .combinedSessionState)
func key(_ code: CGKeyCode, flags: CGEventFlags = [], text: String? = nil, system: Bool = false) {
    for down in [true, false] {
        guard !target.isTerminated,
              let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)
        else { finish("Serato unavailable") }
        event.flags = flags
        if down, let text {
            let units = Array(text.utf16)
            event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        }
        if system {
            event.post(tap: .cghidEventTap)
        } else {
            event.postToPid(pid)
        }
        // A gap between key down and up matches real keyboard timing.
        if down { usleep(35_000) }
    }
}
func read(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
    var value: CFTypeRef?
    AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    return value
}
func focusReport() -> String {
    let app = AXUIElementCreateApplication(pid)
    guard let raw = read(app, kAXFocusedUIElementAttribute as String),
          CFGetTypeID(raw) == AXUIElementGetTypeID()
    else { return "focus unreadable" }
    let focused = unsafeBitCast(raw, to: AXUIElement.self)
    guard let role = read(focused, "AXRole") as? String else { return "focus unreadable" }
    let value = (read(focused, "AXValue") as? String) ?? ""
    let label = (read(focused, "AXDescription") as? String) ?? ""
    return "focus \(role) | \(value.prefix(60)) | \(label.prefix(30))"
}

switch args.first {
case "authorize", "check":
    break
case "state":
    finish(focusReport())
case "search" where args.count == 2:
    let query = args[1]
    guard !query.isEmpty, query.utf16.count <= 255,
          query.rangeOfCharacter(from: .controlCharacters) == nil else {
        finish("Unsupported search text")
    }
    key(3, flags: .maskControl)  // Control-F focuses the search box
    usleep(65_000)
    key(0, flags: .maskCommand)  // Select the previous query so it is replaced
    usleep(20_000)
    // A text event avoids changing the user's clipboard.
    key(0xff, text: query)
case "confirm" where args.count == 2 && args[1] == String(pid):
    key(36) // Return commits the search and highlights the result
case "confirm-system" where args.count == 2 && args[1] == String(pid):
    key(36, system: true) // Fallback: deliver through the session event tap
default:
    finish("Invalid Serato request")
}
finish("ok \(pid)")
