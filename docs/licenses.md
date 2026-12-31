# Licenses

Beamarium is licensed under the Apache License 2.0 (`LICENSE`).

The shell links two UI crates whose licenses decide what Beamarium may choose. Both were read from the crate sources Cargo downloaded for the pinned versions.

| Crate | Version | License | Source checked |
|---|---|---|---|
| `gpui-pre` (GPUI, published from Zed) | 0.3.15 | Apache-2.0 | `LICENSE-APACHE` and `license = "Apache-2.0"` in its `Cargo.toml` |
| `gpui-pre-platform` and `gpui-pre-macos` | 0.3.15 | Apache-2.0 | `LICENSE-APACHE` and `Cargo.toml` |
| `gpui-component` | 0.12.0 | Apache-2.0 | `LICENSE-APACHE` and `license = "Apache-2.0"` in its `Cargo.toml` |

The terminal links Ghostty's library.

| Part | Version | License | Source checked |
|---|---|---|---|
| `ghostty-vt` and `ghostty-vt-sys` | 0.9.0 | Apache-2.0 | `LICENSE` and `Cargo.toml` |
| Ghostty's `libghostty-vt` | 1.1.0 | MIT | `LICENSE-GHOSTTY` in the crates, kept here as `licenses/ghostty.txt` |

The MIT license asks for its notice in every copy, so the app carries `licenses/` in its resources.

Zed's `editor`, `workspace`, and `ui` crates are GPL-3.0. Beamarium depends on none of them. Adding one would make Beamarium GPL, which is the operator's decision, not a convenience.
