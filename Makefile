# The dev-external wrapper keeps build output out of the repo; without it the tools run directly.
DEV ?= $(wildcard $(HOME)/.local/bin/dev-external)
# Output outside the repo lives in the workspace two levels above the main checkout, also when
# make runs in a worktree. Override with WORKSPACE=<dir>.
WORKSPACE ?= $(abspath $(shell git rev-parse --path-format=absolute --git-common-dir)/../../..)

.PHONY: build test lint fmt check deny update-mcp-catalog update-api-contract contract contract-down apple-test apple-integration apple-check

build:
	$(DEV) cargo build --workspace

test:
	$(DEV) cargo test --workspace

lint:
	$(DEV) cargo fmt --all --check
	$(DEV) cargo clippy --workspace --all-targets -- -D warnings

fmt:
	$(DEV) cargo fmt --all

deny:
	$(DEV) cargo deny check licenses

check: lint test

# Size record of the MCP tools/list answer (#63): rewrite after adding or changing tools.
update-mcp-catalog:
	$(DEV) env UPDATE_MCP_CATALOG=1 cargo test -p symmedia --lib mcp_catalog_keeps_its_recorded_size

# Machine-readable /api/v1 contract (#94): the OpenAPI document in `contracts/` and the golden
# answers the Apple app decodes, both written by one test. Rewrite after every route or answer
# change; `make check` fails while either is stale.
update-api-contract:
	$(DEV) env UPDATE_API_CONTRACT=1 cargo test -p symmedia --lib api_contract_and_golden_answers_are_current

# Contract tests against real download clients in Docker with self-made content (M2a).
CONTRACT_ENV ?= $(WORKSPACE)/builds/symaira-media/contract/env
# Raw output of spike S3 (D55): the four post-processing cases of the built-in Usenet engine.
S3_OUT ?= $(WORKSPACE)/Repos/_planning/symaira-media/research/spikes/s3/out

contract:
	CONTRACT_ENV=$(CONTRACT_ENV) tests/contract/up.sh
	CONTRACT_ENV=$(CONTRACT_ENV) S3_OUT=$(S3_OUT) $(DEV) cargo test -p symmedia --test contract_clients --test contract_audiobookshelf --test contract_foreign --test contract_importer --test contract_usenet --test contract_eapi -- --test-threads 3

contract-down:
	CONTRACT_ENV=$(CONTRACT_ENV) docker compose -f tests/contract/compose.yaml down --volumes

# Swift packages of the apps (M3): logic tests without network; integration against a real
# server with the self-made test library (needs network for Wikidata).
apple-test:
	$(DEV) swift test --package-path apple

apple-integration:
	tests/apple/integration.sh

# Generated Xcode project, package tests, app build, German texts and the AppKit review at the
# pinned CoreKit version (M3 phase 5). tvOS builds for the device SDK: only the device binary
# shows a framework link the Apple TV lacks; the simulator has PDFKit (issue #80).
APPLE_BUILDS ?= $(WORKSPACE)/builds/symaira-media/apple
GUI_REVIEW := $(APPLE_BUILDS)/SourcePackages/checkouts/symaira-corekit/swift/scripts/gui-review.py

apple-check: apple-test
	cd apple && xcodegen generate --quiet
	for scheme in SymairaMedia SymmediaServer; do \
		$(DEV) xcodebuild -project apple/SymairaMedia.xcodeproj -scheme $$scheme -configuration Debug \
			-derivedDataPath $(APPLE_BUILDS)/DerivedData -clonedSourcePackagesDirPath $(APPLE_BUILDS)/SourcePackages \
			-quiet build || exit 1; \
	done
	$(DEV) xcodebuild -project apple/SymairaMedia.xcodeproj -scheme SymairaMedia -configuration Debug \
		-destination 'generic/platform=iOS Simulator' \
		-derivedDataPath $(APPLE_BUILDS)/DerivedData -clonedSourcePackagesDirPath $(APPLE_BUILDS)/SourcePackages \
		-quiet build
	$(DEV) xcodebuild -project apple/SymairaMedia.xcodeproj -scheme SymairaMediaSelbstbau -configuration Debug \
		-destination 'generic/platform=iOS Simulator' \
		-derivedDataPath $(APPLE_BUILDS)/DerivedData -clonedSourcePackagesDirPath $(APPLE_BUILDS)/SourcePackages \
		-quiet build
	$(DEV) xcodebuild -project apple/SymairaMedia.xcodeproj -scheme SymairaMediaTV -configuration Debug \
		-destination 'generic/platform=tvOS' CODE_SIGNING_ALLOWED=NO \
		-derivedDataPath $(APPLE_BUILDS)/DerivedData -clonedSourcePackagesDirPath $(APPLE_BUILDS)/SourcePackages \
		-quiet build
	tests/apple/check_tv_links.sh "$(APPLE_BUILDS)/DerivedData/Build/Products/Debug-appletvos/Symaira Media TV.app"
	tests/apple/check_no_provider_history.sh $(APPLE_BUILDS)/DerivedData/Build/Products
	python3 -I tests/apple/check_strings.py
	python3 -I $(GUI_REVIEW) --fail-on error apple/Sources/MediaApp apple/Sources/VideoPlayback apple/Sources/ServerApp apple/Sources/ProviderHistory apple/App
