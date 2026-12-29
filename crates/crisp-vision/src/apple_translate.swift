import Foundation
import NaturalLanguage
import SwiftUI
import Translation

// Only the caller touches Rust memory. A cancelled task may finish after timeout.
private final class ResultBox: @unchecked Sendable {
    let done = DispatchSemaphore(value: 0)
    func wait(until limit: DispatchTime) -> Bool {
        if !Thread.isMainThread { return done.wait(timeout: limit) == .success }
        while DispatchTime.now() < limit {
            if done.wait(timeout: .now()) == .success { return true }
            RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.005))
        }
        return false
    }
    var code: Int32 = -1
    var output = ""
    func finish(_ code: Int32, _ text: String = "") {
        self.code = code
        output = text
        done.signal()
    }
}

@available(macOS 15.0, *)
private func translate(_ session: TranslationSession, _ text: String, _ result: ResultBox) async {
    do {
        let response = try await session.translate(text)
        result.finish(0, response.targetText)
    } catch {
        if #available(macOS 26.0, *), TranslationError.notInstalled ~= error {
            result.finish(1)
        } else {
            result.finish(-1)
        }
    }
}

// Before macOS 26 the only public session constructor is the SwiftUI modifier.
// Attach it to a non-activating, invisible host only after checking installation.
@available(macOS 15.0, *)
@MainActor private func legacySession(_ source: Locale.Language, _ target: Locale.Language,
                                      _ text: String, _ result: ResultBox) -> NSPanel {
    _ = NSApplication.shared
    let panel = NSPanel(contentRect: NSMakeRect(-100, -100, 1, 1),
                        styleMask: [.borderless, .nonactivatingPanel],
                        backing: .buffered, defer: false)
    panel.alphaValue = 0
    panel.ignoresMouseEvents = true
    panel.isReleasedWhenClosed = false
    panel.contentView = NSHostingView(rootView:
        Color.clear.translationTask(source: source, target: target) { session in
            await translate(session, text, result)
        })
    panel.orderBack(nil)
    return panel
}

private func recognize(_ text: String, _ fallback: String) -> String {
    let sample = text.replacingOccurrences(of: #"\[\[CRISP_[0-9]+\]\]"#,
                                           with: "", options: .regularExpression)
    let detector = NLLanguageRecognizer()
    detector.processString(sample)
    return detector.dominantLanguage?.rawValue ?? fallback
}

@_cdecl("crisp_apple_translate")
public func appleTranslate(_ src: UnsafePointer<CChar>?, _ dst: UnsafePointer<CChar>,
                           _ input: UnsafePointer<CChar>?, _ fallback: UnsafePointer<CChar>,
                           _ output: UnsafeMutablePointer<UInt8>, _ capacity: Int,
                           _ length: UnsafeMutablePointer<Int>) -> Int32 {
    guard #available(macOS 15.0, *) else { return 2 }
    let text = input.map { String(cString: $0) }
    let targetTag = String(cString: dst)
    let target = Locale.Language(identifier: targetTag == "zh" ? "zh-Hans" : targetTag)
    let sourceTag = src.map { String(cString: $0) }
        ?? recognize(text ?? "", String(cString: fallback))
    let source = Locale.Language(identifier: sourceTag)
    let result = ResultBox()
    let job = Task.detached {
        // Locale.Language normalizes subtags and infers scripts from regions.
        // Equal language codes alone would silently skip zh-Hans ↔ zh-Hant.
        if let text, let code = source.languageCode, code == target.languageCode,
           source.script == target.script {
            return result.finish(0, text)
        }
        switch await LanguageAvailability().status(from: source, to: target) {
        case .installed: break
        case .supported: return result.finish(1)
        default: return result.finish(2)
        }
        guard let text else { return result.finish(0) }
        if #available(macOS 26.0, *) {
            await translate(TranslationSession(installedSource: source, target: target), text, result)
        } else {
            result.finish(3)
        }
    }

    let limit = DispatchTime.now() + 15
    guard result.wait(until: limit) else { job.cancel(); return -2 }
    if result.code == 3, let text {
        // The vision worker services requests on its main thread.
        guard Thread.isMainThread else { return -1 }
        let completed = MainActor.assumeIsolated {
            let panel = legacySession(source, target, text, result)
            defer { panel.close() }
            return result.wait(until: limit)
        }
        guard completed else { return -2 }
    }
    let bytes = result.output.utf8
    guard bytes.count <= capacity else { return -1 }
    length.pointee = bytes.count
    _ = UnsafeMutableBufferPointer(start: output, count: capacity).initialize(from: bytes)
    return result.code
}
