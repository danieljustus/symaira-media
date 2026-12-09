import MediaApp
import SwiftUI
import SymmediaKit

/// Apple TV (M5): same package as iPhone, iPad and Mac; the scene picks the TV layout.
@main
struct SymairaMediaTVApp: App {
    var body: some Scene {
        MediaAppScene(model: AppModel(store: KeychainCredentialStore()))
    }
}
