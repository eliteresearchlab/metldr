.PHONY: rust check test check-rust companion dev-install
.PHONY: check-codex check-panel check-claude check-pi check-opencode check-google check-chat check-credentials

# Every crate but the PDF module, which needs PDFium and is checked by check-rust.
WORKSPACE := --locked --manifest-path crates/Cargo.toml
ALL := $(WORKSPACE) --workspace --exclude metldr-pdf --features metldr-panel/rune-ui

# Type-check every crate without linking or running tests.
check:
	cargo check $(ALL)

test:
	cargo test $(ALL)

# One crate's tests: make check-companion, make check-ui.
check-%:
	cargo test $(WORKSPACE) -p metldr-$*

check-codex:
	cargo test $(WORKSPACE) -p metldr-session-rpc -p metldr-codex-session

check-panel:
	cargo test $(WORKSPACE) -p metldr-answer-codec -p metldr-panel --features metldr-panel/rune-ui

check-claude: check-claude-session
check-pi: check-pi-session
check-opencode: check-opencode-session
check-google: check-google-interactions
check-chat: check-chat-completions
check-credentials: check-native-credentials

rust:
	npm run build:rust

check-rust:
	node scripts/build-rust.mjs --check

companion:
	cargo build $(WORKSPACE) --release -p metldr-companion --bin metldr-companion

# Builds the extension and the companion, then registers the companion with every installed
# Chromium browser for the unpacked extension in dist. Load dist in chrome://extensions once.
dev-install: companion
	npm run build
	"$${CARGO_TARGET_DIR:-target}/release/metldr-companion" install dist
