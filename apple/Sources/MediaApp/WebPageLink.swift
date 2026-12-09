import SwiftUI
import SymairaTheme

/// Opens a page of the server's web interface (D92): the browser on iPhone, iPad and Mac; the
/// Apple TV has no browser, so it shows the address as QR code for the phone.
struct WebPageButton: View {
    let title: String
    let url: URL
    #if os(tvOS)
    @State private var showsCode = false
    #else
    @Environment(\.openURL) private var openURL
    #endif

    var body: some View {
        #if os(tvOS)
        Button(title) { showsCode = true }
            .sheet(isPresented: $showsCode) { WebPageCode(url: url) }
        #else
        Button(title) { openURL(url) }
        #endif
    }
}

/// Empty library: whoever may add libraries gets the link to that page (D92).
struct NoTitlesYet: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        SymairaPageEmpty(icon: .library, title: L("No Titles Yet"), message:
            L("Titles appear here once the server owner adds a library in the web interface.")) {
            if let url = model.webURL(.libraries) {
                WebPageButton(title: forDevice(tv: L("Show Address…"), other: L("Add a Library…")), url: url)
                    .symairaButtonStyle(.secondary)
            }
        }
    }
}

#if os(tvOS)
/// The address of a web page as QR code and text, like the TV's sign-in (`WaitingForPhone`).
struct WebPageCode: View {
    let url: URL
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        HStack(alignment: .top, spacing: SymairaSpacing.xLarge) {
            if let image = QRCode.image(for: url.absoluteString) {
                Image(uiImage: image)
                    .interpolation(.none)
                    .resizable()
                    .frame(width: 460, height: 460)
                    .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.card))
                    .accessibilityLabel(L("QR code with the address of the web interface"))
            }
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(L("Scan the code with your phone")).symairaText(.title)
                Text(L("Or open this address in a browser:"))
                    .symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                Text(url.absoluteString).symairaText(.title).monospaced()
                Button(L("Done")) { dismiss() }
            }
        }
        .padding(SymairaSpacing.xLarge)
    }
}
#endif
