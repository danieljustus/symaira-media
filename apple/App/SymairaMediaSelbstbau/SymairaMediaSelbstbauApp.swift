import MediaApp
import ProviderHistory
import SwiftUI
import SymmediaKit

/// Self-build variant (ADR 0007, D42, D79): the App Store app plus the provider history fetched
/// on this iPhone. Distributed only as "TestFlight Internal Only".
@main
struct SymairaMediaSelbstbauApp: App {
    private let model: AppModel

    init() {
        let model = AppModel(store: KeychainCredentialStore())
        ProviderHistoryFeature.install(on: model)
        self.model = model
    }

    var body: some Scene {
        MediaAppScene(model: model)
    }
}
