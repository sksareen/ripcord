#if canImport(AppKit)
import AppKit
import Combine
import RipcordKit
import SwiftUI

/// Draws over the screen: where the engine is acting, what a question is about, and the notes
/// guide mode leaves. The windows pass every click through and never take the keyboard.
final class OverlayController {
    private let model: AppModel
    private var windows: [NSWindow] = []
    private var watching: Set<AnyCancellable> = []

    init(model: AppModel) {
        self.model = model
        rebuild()
        NotificationCenter.default.publisher(for: NSApplication.didChangeScreenParametersNotification)
            .sink { [weak self] _ in self?.rebuild() }
            .store(in: &watching)
        model.objectWillChange
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.showOrHide() }
            .store(in: &watching)
    }

    /// One window per screen.
    private func rebuild() {
        windows.forEach { $0.orderOut(nil) }
        // The first screen is the one with the menu bar, and the origin of both coordinate systems.
        let mainHeight = Double(NSScreen.screens.first?.frame.height ?? 0)
        windows = NSScreen.screens.map { screen in
            let window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false)
            window.isOpaque = false
            window.backgroundColor = .clear
            window.hasShadow = false
            window.ignoresMouseEvents = true
            window.level = .statusBar
            window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
            window.isReleasedWhenClosed = false
            let frame = ScreenFrame(
                x: Double(screen.frame.minX),
                y: Double(screen.frame.minY),
                width: Double(screen.frame.width),
                height: Double(screen.frame.height)
            )
            window.contentView = NSHostingView(rootView: OverlayView(model: model, screen: frame, mainHeight: mainHeight))
            window.setFrame(screen.frame, display: false)
            return window
        }
        showOrHide()
    }

    /// With nothing to draw there are no windows on screen at all.
    private func showOrHide() {
        let wanted = !model.state.highlights.isEmpty
        for window in windows where window.isVisible != wanted {
            if wanted {
                window.orderFrontRegardless()
            } else {
                window.orderOut(nil)
            }
        }
    }
}

private struct OverlayView: View {
    @ObservedObject var model: AppModel
    let screen: ScreenFrame
    let mainHeight: Double

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.clear
            ForEach(model.state.highlights) { highlight in
                if let rect = ScreenGeometry.local(highlight.bounds, on: screen, mainHeight: mainHeight) {
                    HighlightMark(rect: rect, kind: highlight.kind, note: highlight.note, screenWidth: screen.width)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .ignoresSafeArea()
        .animation(.easeOut(duration: 0.15), value: model.state.highlights)
    }
}

private struct HighlightMark: View {
    let rect: ScreenRect
    let kind: AppState.Highlight.Kind
    let note: String?
    let screenWidth: Double

    private var color: Color {
        switch kind {
        case .acting: return .accentColor
        case .note: return .yellow
        case .question: return .orange
        }
    }

    var body: some View {
        let grow = 4.0
        RoundedRectangle(cornerRadius: 6, style: .continuous)
            .strokeBorder(color, lineWidth: 3)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(color.opacity(0.12)))
            .frame(width: rect.w + grow * 2, height: rect.h + grow * 2)
            .position(x: rect.x + rect.w / 2, y: rect.y + rect.h / 2)
        if let note {
            Text(note)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.black)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(Capsule().fill(color))
                .fixedSize()
                .position(
                    x: min(max(rect.x + rect.w / 2, 120), screenWidth - 120),
                    y: rect.y + rect.h + grow + 16
                )
        }
    }
}
#endif
