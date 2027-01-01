# Contributing to PgWatch

Thank you for helping improve PgWatch. Contributions that keep the codebase simple, maintainable, and true to native GNOME/Libadwaita conventions are always welcome.

## Development Setup

Install the system build dependencies for your distribution:

- **Fedora:**
  `sudo dnf install rust cargo meson ninja-build gcc pkgconf-pkg-config gtk4-devel libadwaita-devel gtksourceview5-devel openssl-devel gettext`
- **Debian / Ubuntu:**
  `sudo apt install cargo rustc meson ninja-build build-essential pkg-config libgtk-4-dev libadwaita-1-dev libgtksourceview-5-dev libssl-dev gettext`
- **Arch Linux:**
  `sudo pacman -S rust meson ninja base-devel pkgconf gtk4 libadwaita gtksourceview5 openssl gettext`

## Building & Testing

```bash
meson setup _build
meson compile -C _build
_build/src/pgwatch
```

Before opening a pull request, run:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

Live PostgreSQL integration tests in `pgwatch-core` are ignored by default and require `PGWATCH_TEST_HOST` and a disposable test server.

## Pull Request Guidelines

- Keep changes focused on a single feature, fix, or cleanup.
- Place database logic in `crates/pg-core/` and UI code in `src/`.
- Do not commit build directories (`_build*/`, `target/`), packaged binaries (`*.AppImage`), or real credentials.
- Update tests and documentation when changing user-facing behavior or keybindings.
- By contributing, you agree that your contributions will be licensed under `GPL-3.0-or-later`.
