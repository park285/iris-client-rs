SHELL := /bin/bash
unexport CDPATH

.PHONY: rust
rust:
	cargo fmt --all -- --check
	scripts/ci/python-runner.sh -- -I scripts/ci/cargo-clippy-gate.py .
	cargo test --workspace --locked

.PHONY: rust-audit
rust-audit:
	cargo audit -D warnings
	cargo deny --locked check -D warnings
