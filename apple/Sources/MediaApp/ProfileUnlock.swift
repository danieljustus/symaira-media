import SwiftUI
import SymairaTheme
import SymmediaKit

/// Switches to a profile and asks for the PIN or the account password where the server needs
/// it (leaving a child profile, D22, R14). Settings and "Who's watching?" share it.
struct ProfileSwitcher: ViewModifier {
    @Binding var target: Profile?
    var onSwitched: () -> Void = {}
    @Environment(AppModel.self) private var model
    @State private var secret = ""
    @State private var failure: String?
    @State private var asking: Profile?

    func body(content: Content) -> some View {
        content
            .onChange(of: target) { _, profile in
                guard let profile else { return }
                if unlock(profile) == .none {
                    Task { await go(profile, secret: nil) }
                } else {
                    failure = nil
                    asking = profile
                }
            }
            // Closing the question drops its error; the alert is only for switches without one.
            .unlockPresentation(item: $asking, onDismiss: { secret = ""; failure = nil; target = nil }) { profile in
                let needsPin = unlock(profile) == .pin
                let footerText = needsPin
                    ? L("Leaving the child profile needs the PIN of the profile you switch to.")
                    : L("Leaving the child profile needs the password of the account, because this profile has no PIN.")
                #if os(tvOS)
                VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                    Text(String(format: L("Switch to %@"), profile.name))
                        .symairaText(.display)
                        .accessibilityAddTraits(.isHeader)
                    SymairaCardSection(footer: footerText) {
                        SymairaFormRow(needsPin ? L("PIN") : L("Password")) {
                            SecureField(needsPin ? L("PIN") : L("Password"), text: $secret)
                                .textFieldStyle(.symaira)
                                .frame(maxWidth: (needsPin ? 160 : 280) * SymairaMetrics.platformScale)
                                .keyboardType(needsPin ? .numberPad : .default)
                        }
                    }
                    if let failure { SymairaNotice(message: failure, tone: .critical) }
                    HStack(spacing: SymairaSpacing.medium) {
                        Button(L("Cancel")) { asking = nil }.symairaButtonStyle(.secondary)
                        Button(L("Switch Profile")) { Task { await go(profile, secret: secret) } }
                            .symairaButtonStyle(.primary)
                            .disabled(secret.isEmpty)
                    }
                }
                .padding(SymairaSpacing.xLarge)
                .frame(maxWidth: 520 * SymairaMetrics.platformScale)
                .background(SymairaTokens.canvas.ignoresSafeArea())
                #else
                NavigationStack {
                    Form {
                        Section {
                            SecureField(needsPin ? L("PIN") : L("Password"), text: $secret)
                                #if !os(macOS)
                                .keyboardType(needsPin ? .numberPad : .default)
                                #endif
                        } footer: {
                            Text(footerText)
                        }
                        if let failure {
                            Section {
                                SymairaNotice(message: failure, tone: .critical)
                            }
                        }
                    }
                    .formStyle(.grouped)
                    .navigationTitle(String(format: L("Switch to %@"), profile.name))
                    #if os(iOS)
                    .navigationBarTitleDisplayMode(.inline)
                    #endif
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button(L("Cancel")) { asking = nil }
                        }
                        ToolbarItem(placement: .confirmationAction) {
                            Button(L("Switch Profile")) { Task { await go(profile, secret: secret) } }
                                .disabled(secret.isEmpty)
                        }
                    }
                }
                #if os(macOS)
                .frame(minWidth: 420, idealWidth: 480, minHeight: 220)
                #endif
                #endif
            }
            .alert(L("Switching failed"), isPresented: Binding(get: { failure != nil && asking == nil }, set: { if !$0 { failure = nil } })) {
                Button(L("OK"), role: .cancel) { failure = nil }
            } message: {
                Text(failure ?? "")
            }
    }

    private func unlock(_ profile: Profile) -> ProfileUnlock {
        model.profiles?.unlock(for: profile) ?? .none
    }

    private func go(_ profile: Profile, secret: String?) async {
        let needsPin = unlock(profile) == .pin
        do {
            try await model.switchProfile(profile, pin: needsPin ? secret : nil, password: needsPin ? nil : secret)
            asking = nil
            target = nil
            onSwitched()
        } catch {
            self.secret = ""
            failure = switch (error as? APIError)?.code {
            case "forbidden": needsPin ? L("The PIN is wrong.") : L("The password is wrong.")
            case "too_many_attempts": L("Too many wrong answers. Wait 15 minutes, then try again.")
            default: model.message(for: error)
            }
            if asking == nil { target = nil }
        }
    }
}

extension View {
    /// A sheet; full screen on tvOS, where the system keyboard over a sheet closes the sheet.
    @ViewBuilder func unlockPresentation<Item: Identifiable, Content: View>(
        item: Binding<Item?>, onDismiss: @escaping () -> Void, @ViewBuilder content: @escaping (Item) -> Content
    ) -> some View {
        #if os(tvOS)
        fullScreenCover(item: item, onDismiss: onDismiss, content: content)
        #else
        sheet(item: item, onDismiss: onDismiss, content: content)
        #endif
    }

    func profileSwitcher(target: Binding<Profile?>, onSwitched: @escaping () -> Void = {}) -> some View {
        modifier(ProfileSwitcher(target: target, onSwitched: onSwitched))
    }
}
