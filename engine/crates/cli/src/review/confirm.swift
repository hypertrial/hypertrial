// A fresh process and authentication context for one immutable local action.
// Neither the text nor its origin in a terminal establishes who approved it.
import AppKit
import Foundation
import LocalAuthentication

guard let digest = readLine(), digest.count == 64,
      let text = readLine(), !text.isEmpty,
      let bytes = text.data(using: .utf8),
      let payload = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
      let action = payload["operation"] as? String,
      let target = payload["target"] as? String,
      let claim = payload["claim"] as? String else { exit(1) }
let context = LAContext()
context.localizedFallbackTitle = ""
context.touchIDAuthenticationAllowableReuseDuration = 0
let policy = LAPolicy.deviceOwnerAuthenticationWithBiometrics
guard context.canEvaluatePolicy(policy, error: nil) else { exit(1) }

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let dialog = NSAlert()
dialog.messageText = "Hypertrial · \(action) · \(target) · \(claim)"
dialog.informativeText = "Check the statement, reason and revision. Cancel any action you did not initiate.\nDecision \(digest)"
let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 530, height: 285))
scroll.hasVerticalScroller = true
let view = NSTextView(frame: scroll.contentView.bounds)
view.isEditable = false
view.isRichText = false
view.isVerticallyResizable = true
view.autoresizingMask = [.width]
view.textContainer?.widthTracksTextView = true
view.font = .monospacedSystemFont(ofSize: 13, weight: .regular)
guard let pretty = try? JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted, .sortedKeys]),
      let rendered = String(data: pretty, encoding: .utf8) else { exit(1) }
view.string = rendered
scroll.documentView = view
dialog.accessoryView = scroll
dialog.addButton(withTitle: "Cancel")
dialog.addButton(withTitle: "Confirm with Touch ID")
app.activate(ignoringOtherApps: true)
guard dialog.runModal() == .alertSecondButtonReturn else { exit(1) }
context.evaluatePolicy(policy, localizedReason: "Hypertrial · \(action) · \(target) · \(claim) · \(digest.prefix(16))") { success, _ in
    exit(success ? 0 : 1)
}
dispatchMain()
