import SwiftUI
import SymairaTheme
import SymmediaKit

/// Settings (⌘,, SHELL-7): server, profile, appearance, this device and the own account (R54).
struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @AppStorage("media_appearance") private var appearance: SymairaAppearance = .mediaDefault
    @AppStorage(AppModel.askForRatingKey) private var askForRating = true
    @State private var switchTo: Profile?
    @State private var creatingProfile = false
    @State private var confirmSignOut = false
    @State private var confirmDelete = false
    @State private var failure: String?
    /// The sharing the user just chose; nil means the server's answer decides the switch (#1, D101).
    @State private var shareViewsChoice: Bool?

    var body: some View {
        #if os(tvOS)
        tvBody
        #else
        formBody
        #endif
    }

    #if !os(tvOS)
    private var formBody: some View {
        Form {
            if let failure {
                Section {
                    SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil })
                }
            }
            if let server = model.server {
                Section(L("Server")) {
                    LabeledContent {
                        SymairaStatusLabel(model.reachable ? L("Connected") : L("Unreachable"), tone: model.reachable ? .positive : .critical)
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(server.name)
                            Text(server.url.absoluteString).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                        }
                    }
                    LabeledContent(L("Account"), value: server.accountName)
                    if let manage = model.webURL(.manage) {
                        LabeledContent {
                            WebPageButton(title: L("Open…"), url: manage)
                                .symairaButtonStyle(.secondary)
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(L("Manage Server"))
                                Text(L("Accounts, libraries and settings in the web interface")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            }
                        }
                    }
                }
                profileFormSection
                #if os(iOS)
                ArrivalNoticesSection()
                #endif
                AreaSettingsSection()
                if let extra = model.settingsExtension { extra() }
            }
            if model.isDemo {
                Section {
                    LabeledContent {
                        Button(L("End Demo")) { model.endDemo() }.symairaButtonStyle(.secondary)
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("Demo Mode"))
                            Text(L("Content from the app, no server connected.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                        }
                    }
                } header: {
                    Text(L("Demo"))
                } footer: {
                    Text(forDevice(mac: L("Everything in the demo stays on this Mac and ends with it. Nothing is sent to a server."), other: L("Everything in the demo stays on this device and ends with it. Nothing is sent to a server.")))
                }
                profileFormSection
            }
            if model.server != nil || model.isDemo {
                // TestFlight feedback ABuvXg2LO2gxm1MbIdKkQBM: stars after the film, and the
                // offer to free its space on the server.
                Section {
                    Toggle(isOn: $askForRating) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("Ask for a Rating"))
                            Text(L("When a film ends, the app asks for stars and offers to remove it from the server.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                        }
                    }
                    .tint(SymairaTokens.selected)
                } header: {
                    Text(L("After Watching"))
                } footer: {
                    Text(forDevice(mac: L("Applies to this Mac."), other: L("Applies to this device.")))
                }
            }
            Section(L("Appearance")) {
                LabeledContent {
                    SymairaAppearancePicker(selection: $appearance)
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L("Appearance"))
                        Text(L("System, light or dark")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                }
            }
            if model.server != nil {
                Section {
                    LabeledContent {
                        Button(L("Sign Out…")) { confirmSignOut = true }.symairaButtonStyle(.secondary)
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("Sign Out"))
                            Text(L("Connect again with a new code or your password.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                        }
                    }
                } header: {
                    Text(forDevice(mac: L("This Mac"), other: L("This Device")))
                } footer: {
                    Text(forDevice(mac: L("Signing out removes this Mac from your devices on the server. Your history stays."), other: L("Signing out removes this device from your devices on the server. Your history stays.")))
                }
                accountFormSection
            }
            if model.isDemo {
                accountFormSection
                Section {
                    ForEach(DemoCatalog.credits) { credit in
                        LabeledContent {
                            Link(credit.license, destination: credit.licenseURL)
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(credit.work)
                                Text(credit.publicDomain ? credit.author : String(format: L("© %@"), credit.author))
                                    .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            }
                        }
                    }
                } header: {
                    Text(L("Clips in the Demo"))
                } footer: {
                    Text(L("Short excerpts of open films, used under their Creative Commons license, and a public-domain book."))
                }
            }
            Section(L("About")) {
                LabeledContent(L("Version"), value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev")
            }
        }
        .formStyle(.grouped)
        .font(SymairaTypography.body)
        .foregroundStyle(SymairaTokens.ink)
        .modifier(SettingsDialogs(confirmSignOut: $confirmSignOut, confirmDelete: $confirmDelete, switchTo: $switchTo, delete: delete))
        .sheet(isPresented: $creatingProfile) {
            NewProfileForm { _ in creatingProfile = false }.environment(model)
        }
    }

    @ViewBuilder private var profileFormSection: some View {
        if let list = model.profiles, !list.profiles.isEmpty {
            Section {
                ForEach(list.profiles) { profile in
                    let desc = profileDescription(profile)
                    LabeledContent {
                        if profile.id == list.activeProfileId {
                            SymairaBadge(L("Active"), tone: .positive)
                        } else {
                            Button(L("Switch")) { switchTo = profile }
                                .symairaButtonStyle(.secondary)
                        }
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(profile.name)
                            if !desc.isEmpty {
                                Text(desc).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            }
                        }
                    }
                }
                if shareViewsProfile != nil { shareViewsToggle }
                if model.canCreateProfiles {
                    LabeledContent {
                        Button(L("New Profile…")) { creatingProfile = true }.symairaButtonStyle(.secondary)
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("New Profile"))
                            Text(L("For someone who watches with this account, also a child.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                        }
                    }
                }
            } header: {
                Text(L("Profile"))
            } footer: {
                Text(L("The profile decides the audio language, the age limit and what continues on Home."))
            }
        }
    }

    /// Whether the other profiles of this server see what this one watched and rated (#1, D101).
    private var shareViewsToggle: some View {
        Toggle(isOn: shareViewsBinding) {
            VStack(alignment: .leading, spacing: 2) {
                Text(L("Share What I Watch"))
                Text(L("Others on this server see what this profile watched and rated on the title page. Guests see none of it."))
                    .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            }
        }
        .tint(SymairaTokens.selected)
    }

    @ViewBuilder private var accountFormSection: some View {
        Section {
            LabeledContent {
                if model.me?.canDeleteAccount == true {
                    Button(L("Delete Account…"), role: .destructive) { confirmDelete = true }.symairaButtonStyle(.secondary)
                } else if model.me?.canDeleteAccount == false {
                    SymairaLockedLabel(L("Owner"))
                }
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(L("Delete Account"))
                    if let name = model.isDemo ? model.me?.account.name : model.server?.accountName {
                        Text(name).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                }
            }
        } header: {
            Text(L("Account"))
        } footer: {
            Text(model.isDemo
                ? L("On a server this deletes your profiles, history, requests and devices. In the demo it ends the demo.")
                : model.me?.canDeleteAccount == false
                ? L("The owner's account belongs to the server and is deleted with it.")
                : L("Deleting the account removes your profiles, history, requests and devices from the server."))
        }
    }
    #endif

    #if os(tvOS)
    private var tvBody: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                // A tab of its own on the TV: the same heading as the other pages.
                Text(L("Settings")).symairaText(.display).accessibilityAddTraits(.isHeader)
                if let failure {
                    SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil })
                }
                if let server = model.server {
                    SymairaCardSection(L("Server")) {
                        SymairaFormRow(server.name, description: server.url.absoluteString) {
                            SymairaStatusLabel(model.reachable ? L("Connected") : L("Unreachable"), tone: model.reachable ? .positive : .critical)
                        }
                        SymairaFormRow(L("Account"), description: server.accountName)
                        // Only with a management right: the app links to the web, it never manages (D92).
                        if let manage = model.webURL(.manage) {
                            SymairaFormRow(L("Manage Server"), description: L("Accounts, libraries and settings in the web interface")) {
                                WebPageButton(title: L("Show Address…"), url: manage)
                                    .symairaButtonStyle(.secondary)
                            }
                        }
                    }
                    profileSection
                    accountsOnThisTV
                    AreaSettingsSection()
                    if let extra = model.settingsExtension { extra() }
                }
                if model.isDemo {
                    SymairaCardSection(L("Demo"), footer: L("Everything in the demo stays on this device and ends with it. Nothing is sent to a server.")) {
                        SymairaFormRow(L("Demo Mode"), description: L("Content from the app, no server connected.")) {
                            Button(L("End Demo")) { model.endDemo() }.symairaButtonStyle(.secondary)
                        }
                    }
                    profileSection
                }
                if model.server != nil || model.isDemo {
                    SymairaCardSection(L("After Watching"), footer: L("Applies to this device.")) {
                        SymairaFormRow(L("Ask for a Rating"), description: L("When a film ends, the app asks for stars and offers to remove it from the server.")) {
                            Toggle(L("Ask for a Rating"), isOn: $askForRating)
                                .labelsHidden()
                                .tint(SymairaTokens.selected)
                        }
                    }
                }
                SymairaCardSection(L("Appearance")) {
                    SymairaFormRow(L("Appearance"), description: L("System, light or dark")) {
                        SymairaAppearancePicker(selection: $appearance)
                    }
                }
                if model.server != nil {
                    SymairaCardSection(L("This Device"), footer: L("Signing out removes this device from your devices on the server. Your history stays.")) {
                        SymairaFormRow(L("Sign Out"), description: L("Connect again with a new code or your password.")) {
                            Button(L("Sign Out…")) { confirmSignOut = true }.symairaButtonStyle(.secondary)
                        }
                    }
                    accountSection
                }
                if model.isDemo {
                    accountSection
                    SymairaCardSection(L("Clips in the Demo"), footer: L("Short excerpts of open films, used under their Creative Commons license, and a public-domain book.")) {
                        ForEach(DemoCatalog.credits) { credit in
                            SymairaFormRow(credit.work, description: credit.publicDomain ? credit.author : String(format: L("© %@"), credit.author)) {
                                Link(credit.license, destination: credit.licenseURL)
                            }
                        }
                    }
                }
                SymairaCardSection(L("About")) {
                    SymairaFormRow(L("Version"), description: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev")
                }
            }
            .padding(SymairaSpacing.xLarge)
        }
        .font(SymairaTypography.body)
        .foregroundStyle(SymairaTokens.ink)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        .modifier(SettingsDialogs(confirmSignOut: $confirmSignOut, confirmDelete: $confirmDelete, switchTo: $switchTo, delete: delete))
        // Full screen: the system keyboard over a sheet closes the sheet on tvOS.
        .fullScreenCover(isPresented: $creatingProfile) {
            NewProfileForm { _ in creatingProfile = false }.environment(model)
        }
    }

    @ViewBuilder private var profileSection: some View {
        if let list = model.profiles, !list.profiles.isEmpty {
            SymairaCardSection(L("Profile"), footer: L("The profile decides the audio language, the age limit and what continues on Home.")) {
                ForEach(list.profiles) { profile in
                    SymairaFormRow(profile.name, description: profileDescription(profile)) {
                        if profile.id == list.activeProfileId {
                            SymairaBadge(L("Active"), tone: .positive)
                        } else {
                            Button(L("Switch")) { switchTo = profile }
                                .symairaButtonStyle(.secondary)
                        }
                    }
                }
                if shareViewsProfile != nil {
                    SymairaFormRow(L("Share What I Watch"), description: L("Others on this server see what this profile watched and rated on the title page. Guests see none of it.")) {
                        Toggle(L("Share What I Watch"), isOn: shareViewsBinding)
                            .labelsHidden()
                            .tint(SymairaTokens.selected)
                    }
                }
                if model.canCreateProfiles {
                    SymairaFormRow(L("New Profile"), description: L("For someone who watches with this account, also a child.")) {
                        Button(L("New Profile…")) { creatingProfile = true }.symairaButtonStyle(.secondary)
                    }
                }
            }
        }
    }

    /// Everyone in the household with their own account on this TV (D109).
    private var accountsOnThisTV: some View {
        SymairaCardSection(L("Accounts on This Apple TV"), footer: L("“Who’s watching?” shows the profiles of every account here. Signing out removes only the active account; the next one takes over.")) {
            SymairaFormRow(L("Signed In"), description: ([model.server?.accountName] + model.otherAccounts.map { Optional($0.stored.accountName) })
                .compactMap { $0 }.joined(separator: ", "))
            SymairaFormRow(L("Add Account"), description: L("Someone else signs in with their own name and password.")) {
                Button(L("Add Account…")) { model.addingAccount = true }.symairaButtonStyle(.secondary)
            }
        }
    }

    @ViewBuilder private var accountSection: some View {
        SymairaCardSection(L("Account"), footer: model.isDemo
            ? L("On a server this deletes your profiles, history, requests and devices. In the demo it ends the demo.")
            : model.me?.canDeleteAccount == false
            ? L("The owner's account belongs to the server and is deleted with it.")
            : L("Deleting the account removes your profiles, history, requests and devices from the server.")) {
            SymairaFormRow(L("Delete Account"), description: model.isDemo ? model.me?.account.name : model.server?.accountName) {
                if model.me?.canDeleteAccount == true {
                    Button(L("Delete Account…"), role: .destructive) { confirmDelete = true }.symairaButtonStyle(.secondary)
                } else if model.me?.canDeleteAccount == false {
                    SymairaLockedLabel(L("Owner"))
                }
            }
        }
    }
    #endif

    /// The profile whose sharing the switch sets: the active one, unless this is a server that
    /// does not know the setting (older than #1, D101) or a child profile, which has none.
    private var shareViewsProfile: Profile? {
        guard let profile = model.profiles?.active, profile.shareViews != nil, !profile.isChild else { return nil }
        return profile
    }

    private var shareViewsBinding: Binding<Bool> {
        Binding(get: { shareViewsChoice ?? shareViewsProfile?.shareViews ?? false },
                set: { next in
                    shareViewsChoice = next
                    Task { await setShareViews(next) }
                })
    }

    /// The server's answer sets the switch; a failed call leaves it as it was (revert).
    private func setShareViews(_ share: Bool) async {
        do {
            try await model.call { try await $0.setShareViews(share) }
        } catch {
            failure = model.message(for: error)
        }
        await model.refreshAccount()
        shareViewsChoice = nil
    }

    private func profileDescription(_ profile: Profile) -> String {
        var parts: [String] = []
        if profile.isChild { parts.append(L("Child")) }
        if let age = profile.maxAge { parts.append(String(format: L("up to age %d"), age)) }
        if !profile.languages.isEmpty { parts.append(profile.languages.compactMap(Self.languageName).joined(separator: ", ")) }
        return parts.joined(separator: " · ")
    }

    nonisolated static func languageName(_ code: String) -> String? {
        let short = ["ger": "de", "deu": "de", "eng": "en", "fre": "fr", "fra": "fr", "spa": "es", "ita": "it", "jpn": "ja"][code] ?? code
        return Locale.current.localizedString(forLanguageCode: short) ?? code
    }

    private func delete() async {
        do {
            try await model.deleteAccount()
        } catch {
            failure = model.message(for: error)
        }
    }
}

private struct SettingsDialogs: ViewModifier {
    @Environment(AppModel.self) private var model
    @Binding var confirmSignOut: Bool
    @Binding var confirmDelete: Bool
    @Binding var switchTo: Profile?
    let delete: () async -> Void

    func body(content: Content) -> some View {
        content
            .confirmationDialog(forDevice(mac: L("Sign out this Mac?"), other: L("Sign out this device?")), isPresented: $confirmSignOut, titleVisibility: .visible) {
                Button(L("Sign Out"), role: .destructive) { Task { await model.signOut() } }
                Button(L("Cancel"), role: .cancel) {}
            } message: {
                Text(forDevice(mac: L("This Mac stops playing from your server until you connect again."), other: L("This device stops playing from your server until you connect again.")))
            }
            .confirmationDialog(L("Delete your account?"), isPresented: $confirmDelete, titleVisibility: .visible) {
                Button(L("Delete Account"), role: .destructive) { Task { await delete() } }
                Button(L("Cancel"), role: .cancel) {}
            } message: {
                Text(model.isDemo
                    ? L("In the demo nothing is stored, so this only ends the demo. On a server it cannot be undone.")
                    : L("Your profiles, history, requests and devices are deleted on the server. This cannot be undone."))
            }
            .profileSwitcher(target: $switchTo)
    }
}
