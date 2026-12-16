import SwiftUI
import SymairaTheme
import SymmediaKit

/// A new profile of the own account (D110): its name and, for a child, the age limit. Settings,
/// "Who uses this device?" and the Apple TV share it.
struct NewProfileForm: View {
    @Environment(AppModel.self) private var model
    var onDone: (Profile?) async -> Void
    @State private var name = ""
    @State private var isChild = false
    @State private var maxAge = 12
    @State private var working = false
    @State private var failure: String?

    static let ages = [0, 6, 12, 16]

    private var trimmed: String { name.trimmingCharacters(in: .whitespaces) }

    var body: some View {
        #if os(tvOS)
        VStack(alignment: .leading, spacing: SymairaSpacing.large) {
            Text(L("New Profile")).symairaText(.display).accessibilityAddTraits(.isHeader)
            SymairaCardSection(footer: L("A profile keeps its own history, watchlist and audio languages. A child profile only sees titles up to its age.")) {
                SymairaFormRow(L("Name")) {
                    TextField(L("Name"), text: $name)
                        .textFieldStyle(.symaira)
                        .frame(maxWidth: 420 * SymairaMetrics.platformScale)
                }
                SymairaFormRow(L("Child Profile")) {
                    Toggle(L("Child Profile"), isOn: $isChild).labelsHidden().tint(SymairaTokens.selected)
                }
                if isChild {
                    SymairaFormRow(L("Age Limit")) {
                        SymairaSegmentedControl(L("Age Limit"), selection: $maxAge,
                                                options: Self.ages.map { (value: $0, label: String(format: L("up to age %d"), $0)) })
                    }
                }
            }
            if let failure { SymairaNotice(message: failure, tone: .critical) }
            HStack(spacing: SymairaSpacing.medium) {
                Button(L("Cancel")) { Task { await onDone(nil) } }.symairaButtonStyle(.secondary)
                Button(working ? L("Creating…") : L("Create Profile")) { Task { await create() } }
                    .symairaButtonStyle(.primary)
                    .disabled(working || trimmed.isEmpty)
            }
        }
        .padding(SymairaSpacing.xLarge)
        .frame(maxWidth: 900 * SymairaMetrics.platformScale)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        #else
        NavigationStack {
            Form {
                Section {
                    TextField(L("Name"), text: $name)
                    Toggle(L("Child Profile"), isOn: $isChild).tint(SymairaTokens.selected)
                    if isChild { ageRow }
                } footer: {
                    Text(L("A profile keeps its own history, watchlist and audio languages. A child profile only sees titles up to its age."))
                }
                if let failure {
                    Section { SymairaNotice(message: failure, tone: .critical) }
                }
            }
            .formStyle(.grouped)
            .navigationTitle(L("New Profile"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L("Cancel")) { Task { await onDone(nil) } }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Create Profile")) { Task { await create() } }
                        .disabled(working || trimmed.isEmpty)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, idealWidth: 480, minHeight: 280)
        #endif
        #endif
    }

    #if !os(tvOS)
    private var ageRow: some View {
        Picker(L("Age Limit"), selection: $maxAge) {
            ForEach(Self.ages, id: \.self) { age in
                Text(String(format: L("up to age %d"), age)).tag(age)
            }
        }
    }
    #endif

    private func create() async {
        working = true
        failure = nil
        defer { working = false }
        do {
            let profile = try await model.createProfile(name: trimmed, isChild: isChild, maxAge: isChild ? maxAge : nil)
            await onDone(profile)
        } catch let error as APIError where error.code == "name_taken" {
            failure = L("A profile with this name exists already.")
        } catch {
            failure = model.message(for: error)
        }
    }
}

#if !os(tvOS)
/// iPhone, iPad and Mac: once after pairing an account with several profiles, who uses this
/// device; a new profile right here when the account may add one (D110).
struct WhoUsesThisDevice: View {
    @Environment(AppModel.self) private var model
    @State private var target: Profile?
    @State private var creating = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(model.profiles?.profiles ?? []) { profile in
                        LabeledContent {
                            if profile.id == model.profiles?.activeProfileId {
                                Button(L("Use This Profile")) { model.choosesProfile = false }
                                    .symairaButtonStyle(.primary)
                            } else {
                                Button(L("Use This Profile")) { target = profile }
                                    .symairaButtonStyle(.secondary)
                            }
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(profile.name)
                                if profile.isChild {
                                    Text(L("Child")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                                }
                            }
                        }
                    }
                    if model.canCreateProfiles {
                        Button(L("New Profile…")) { creating = true }
                    }
                } footer: {
                    Text(forDevice(mac: L("This Mac starts with this profile. You can switch any time in Settings."),
                                   other: L("This device starts with this profile. You can switch any time in Settings.")))
                }
            }
            .formStyle(.grouped)
            .navigationTitle(forDevice(mac: L("Who Uses This Mac?"), other: L("Who Uses This Device?")))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L("Later")) { model.choosesProfile = false }
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 440, idealWidth: 500, minHeight: 320)
        #endif
        .profileSwitcher(target: $target, onSwitched: { model.choosesProfile = false })
        .sheet(isPresented: $creating) {
            NewProfileForm { profile in
                creating = false
                if let profile { target = profile }
            }
            .environment(model)
        }
    }
}
#endif
