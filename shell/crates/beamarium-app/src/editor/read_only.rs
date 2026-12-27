//! Which files the editor opens read-only regardless of their permissions.

use std::path::{Component, Path};

/// Folders of a project that hold its dependencies and build output.
const NOT_THE_PROJECT: &[&str] = &["deps", "_build"];

/// Whether `path` opens read-only in a workspace at `root`: it lives outside the workspace,
/// as the toolchain's sources do, or in a dependency or the build output inside it. Go to
/// definition reaches such files, and a save there would write into someone else's code.
pub fn outside_project(root: &Path, path: &Path) -> bool {
    let Ok(inside) = path.strip_prefix(root) else {
        return true;
    };
    inside.components().any(|c| match c {
        Component::Normal(name) => NOT_THE_PROJECT.iter().any(|d| name == *d),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toolchain_and_dependencies_open_read_only() {
        let root = Path::new("/w/toy_mix");
        assert!(outside_project(
            root,
            Path::new("/opt/elixir/lib/elixir/lib/gen_server.ex")
        ));
        assert!(outside_project(
            root,
            Path::new("/w/toy_mix/deps/jason/lib/jason.ex")
        ));
        assert!(outside_project(
            root,
            Path::new("/w/toy_mix/_build/dev/lib/x.ex")
        ));
        assert!(!outside_project(
            root,
            Path::new("/w/toy_mix/lib/toy_mix/counter.ex")
        ));
        assert!(outside_project(
            root,
            Path::new("/w/toy_mix_other/lib/a.ex")
        ));
    }
}
