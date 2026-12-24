// Compiled into the pinned Termini target by build.sh. The surface is display
// only: Octarium retains the AppKit responder, IME, and daemon PTY control.
#if os(macOS)
import AppKit

@MainActor
private final class Projection: NSView {
    let controller = TerminiTerminalController()
    let surface = SurfaceContainerView(runtime: .shared)

    init() {
        super.init(frame: .zero)
        surface.octariumDisplayOnly = true
        surface.bind(controller: controller)
        surface.autoresizingMask = [.width, .height]
        addSubview(surface)
    }

    required init?(coder: NSCoder) { nil }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    @objc func octariumVisibleText() -> String? { controller.visibleText() }
}

@_cdecl("octarium_termini_create_v1")
public func octariumTerminiCreate() -> UnsafeMutableRawPointer? {
    MainActor.assumeIsolated {
        guard TerminiRuntime.shared.app != nil else { return nil }
        return Unmanaged.passRetained(Projection()).toOpaque()
    }
}

@_cdecl("octarium_termini_feed_v1")
public func octariumTerminiFeed(_ pointer: UnsafeMutableRawPointer, _ bytes: UnsafePointer<UInt8>, _ count: Int) {
    MainActor.assumeIsolated {
        Unmanaged<Projection>.fromOpaque(pointer).takeUnretainedValue()
            .controller.processRemoteOutput(Data(bytes: bytes, count: count))
    }
}

@_cdecl("octarium_termini_size_v1")
public func octariumTerminiSize(_ pointer: UnsafeMutableRawPointer, _ result: UnsafeMutablePointer<UInt16>) -> Bool {
    MainActor.assumeIsolated {
        let view = Unmanaged<Projection>.fromOpaque(pointer).takeUnretainedValue()
        guard let size = view.controller.currentSize() else { return false }
        let scale = view.window?.backingScaleFactor ?? 1
        result[0] = UInt16(clamping: size.rows)
        result[1] = UInt16(clamping: size.columns)
        result[2] = UInt16(clamping: Int(ceil(Double(size.cellWidthPixels) / scale)))
        result[3] = UInt16(clamping: Int(ceil(Double(size.cellHeightPixels) / scale)))
        return true
    }
}

@_cdecl("octarium_termini_visible_v1")
public func octariumTerminiVisible(_ pointer: UnsafeMutableRawPointer, _ visible: Bool) {
    MainActor.assumeIsolated {
        let view = Unmanaged<Projection>.fromOpaque(pointer).takeUnretainedValue()
        view.surface.isRenderVisible = visible
    }
}

@_cdecl("octarium_termini_font_v1")
public func octariumTerminiFont(_ pointer: UnsafeMutableRawPointer, _ family: UnsafePointer<CChar>?, _ size: Double) {
    MainActor.assumeIsolated {
        let view = Unmanaged<Projection>.fromOpaque(pointer).takeUnretainedValue()
        view.surface.terminalAppearance = .init(
            fontSize: size > 0 ? size : nil,
            fontFamily: family.map { .init(name: String(cString: $0)) }
        )
    }
}
#endif
