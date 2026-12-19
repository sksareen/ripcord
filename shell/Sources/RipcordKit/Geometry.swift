// Where on a screen to draw something the engine located.

/// A screen as AppKit describes it: its frame in points with the origin at the bottom left of
/// the main display and y going up.
public struct ScreenFrame: Equatable, Sendable {
    public var x, y, width, height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }
}

public enum ScreenGeometry {
    /// The engine reports rectangles the way accessibility does: global points with the origin at
    /// the top left of the main display and y going down. This is the same rectangle inside a
    /// window that covers `screen`, measured from that window's top left, or nil when the
    /// rectangle is not on that screen at all.
    public static func local(_ rect: ScreenRect, on screen: ScreenFrame, mainHeight: Double) -> ScreenRect? {
        let top = mainHeight - (screen.y + screen.height)
        let moved = ScreenRect(x: rect.x - screen.x, y: rect.y - top, w: rect.w, h: rect.h)
        let outside = moved.x >= screen.width || moved.y >= screen.height || moved.x + moved.w <= 0 || moved.y + moved.h <= 0
        return outside ? nil : moved
    }
}
