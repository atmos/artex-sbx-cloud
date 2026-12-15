PREFIX ?= $(HOME)/.local

.PHONY: build test test-recovery lint install
build:
	cargo build --release --locked
test:
	cargo test --locked
	bash tests/network.sh
test-recovery:
	cargo build --locked
	bash tests/recovery.sh
lint:
	cargo fmt --all --check
	cargo clippy --locked --all-targets -- -D warnings
	shellcheck -x -S warning host/bootstrap host/deadline host/gateway.sh host/model-server host/network.sh host/panel-build host/sandbox.sh tests/network.sh tests/recovery.sh
install: build
	install -d "$(PREFIX)/bin"
	install -m 755 target/release/artex-sbx-cloud "$(PREFIX)/bin/artex-sbx-cloud"
