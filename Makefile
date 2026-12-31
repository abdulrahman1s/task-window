# Inside `nix develop`, which has the compiler and the font.

start:
	cargo run --release

test:
	cargo test

fmt:
	cargo fmt
	treefmt

lint:
	cargo fmt --check
	treefmt --ci
	cargo clippy --all-targets -- --deny warnings
	actionlint

# These need nothing but Nix.
build:
	nix build

check:
	nix flake check --print-build-logs

screenshot:
	nix build .#screenshot --out-link result-screenshot
	install -m 644 result-screenshot docs/window.png

.PHONY: start test fmt lint build check screenshot
