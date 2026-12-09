import MediaApp
import SwiftUI
import SymmediaKit

@main
struct SymairaMediaApp: App {
    var body: some Scene {
        MediaAppScene(model: AppModel(store: KeychainCredentialStore()))
    }
}
