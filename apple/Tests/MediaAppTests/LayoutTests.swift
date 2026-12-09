import CoreGraphics
import Testing
@testable import MediaApp

/// Badges wrap instead of widening the page (TestFlight feedback APfsw6lFCWOPbxmHn9wHcLk).
struct LayoutTests {
    @Test func badgesWrapIntoTheNextRow() {
        let badge = CGSize(width: 100, height: 20)
        let wide = WrappingRow.arrange([badge, badge, badge], width: 250, spacing: 10)
        #expect(wide.points == [CGPoint(x: 0, y: 0), CGPoint(x: 110, y: 0), CGPoint(x: 0, y: 30)])
        #expect(wide.size == CGSize(width: 210, height: 50))
        // Room for all: one row, as wide as the badges.
        let one = WrappingRow.arrange([badge, badge], width: .infinity, spacing: 10)
        #expect(one.size == CGSize(width: 210, height: 20))
        // A single badge wider than the row keeps its own row and never loops.
        #expect(WrappingRow.arrange([CGSize(width: 300, height: 20)], width: 250, spacing: 10).points == [.zero])
    }
}
