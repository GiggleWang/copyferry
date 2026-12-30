import AppKit
import CopyferryKit
import UserNotifications

/// Tells about files that arrived or did not. A click shows them in Finder.
@MainActor
final class Notifications: NSObject, UNUserNotificationCenterDelegate {
    private var announcer = Announcer()

    /// Call with every change.
    func update(_ link: LinkStatus?) {
        guard let link else { return }
        let news = announcer.news(link.transfers ?? [], peer: link.peer?.name ?? "对方")
        if !news.isEmpty {
            Task { await post(news) }
        }
    }

    private func post(_ news: [News]) async {
        #if !FAKE
            let center = UNUserNotificationCenter.current()
            center.delegate = self
            // The system asks only the first time, now that it is clear why.
            guard (try? await center.requestAuthorization(options: [.alert, .sound])) == true
            else { return }
            for item in news {
                enqueue(item, on: center)
            }
        #endif
    }

    #if !FAKE
        private func enqueue(_ item: News, on center: UNUserNotificationCenter) {
            let content = UNMutableNotificationContent()
            content.title = item.title
            content.body = item.text
            content.userInfo = item.path.map { ["path": $0] } ?? [:]
            let request = UNNotificationRequest(
                identifier: UUID().uuidString, content: content, trigger: nil)
            center.add(request, withCompletionHandler: nil)
        }
    #endif

    /// Also while one of our windows is in front.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        let info = response.notification.request.content.userInfo
        guard let path = info["path"] as? String else { return }
        await MainActor.run {
            NSWorkspace.shared.activateFileViewerSelecting([URL(filePath: path)])
        }
    }
}
