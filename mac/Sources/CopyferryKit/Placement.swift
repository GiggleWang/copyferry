import CoreGraphics

public enum Placement {
    private static let margin: CGFloat = 8
    private static let gap: CGFloat = 6

    /// Where a window belongs that opens from a status bar icon. Without a
    /// visible icon, in the middle of the screen.
    public static func frame(size: CGSize, under icon: CGRect?, in screen: CGRect) -> CGRect {
        let room = screen.insetBy(dx: margin, dy: margin)
        let size = CGSize(
            width: min(size.width, room.width), height: min(size.height, room.height))
        // The icon is in the menu bar, which is just above `screen`. When there
        // is no space for it, the system moves it out of sight.
        guard let icon, (screen.minX...screen.maxX).contains(icon.midX),
            abs(icon.minY - screen.maxY) < 100
        else {
            return CGRect(
                x: screen.midX - size.width / 2, y: screen.midY - size.height / 2,
                width: size.width, height: size.height)
        }
        let x = min(max(icon.midX - size.width / 2, room.minX), room.maxX - size.width)
        let top = min(icon.minY - gap, screen.maxY - gap)
        return CGRect(origin: CGPoint(x: x, y: max(top - size.height, room.minY)), size: size)
    }
}
