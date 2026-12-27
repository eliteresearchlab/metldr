.PHONY: rust check test check-rust companion dev-install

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
	cargo test $(WORKSPACE) -p metldr-$* $(if $(filter panel,$*),--features rune-ui)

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
