//! Which highlighter each file gets. Elixir is built into gpui-component; Erlang and HEEx
//! grammars are registered here once at startup.

use std::path::Path;

use gpui_component::highlighter::{GrammarConfig, LanguageRegistry};

pub fn register() {
    let registry = LanguageRegistry::singleton();
    registry.register(
        "erlang",
        &GrammarConfig::new(
            "erlang",
            tree_sitter::Language::new(tree_sitter_erlang::LANGUAGE),
            vec![],
            tree_sitter_erlang::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
    );
    registry.register(
        "heex",
        &GrammarConfig::new(
            "heex",
            tree_sitter::Language::new(tree_sitter_heex::LANGUAGE),
            vec![],
            tree_sitter_heex::HIGHLIGHTS_QUERY,
            tree_sitter_heex::INJECTIONS_QUERY,
            "",
        ),
    );
}

pub fn for_path(path: &Path) -> &'static str {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(name, "rebar.config" | "sys.config" | "rebar.lock") || name.ends_with(".app.src") {
        return "erlang";
    }
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "ex" | "exs" => "elixir",
        "erl" | "hrl" | "escript" | "config" => "erlang",
        "heex" => "heex",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elixir_erlang_and_heex_files_get_their_highlighters() {
        for (path, language) in [
            ("lib/a.ex", "elixir"),
            ("mix.exs", "elixir"),
            ("src/a.erl", "erlang"),
            ("include/a.hrl", "erlang"),
            ("src/toy.app.src", "erlang"),
            ("rebar.config", "erlang"),
            ("lib/a_web/page.html.heex", "heex"),
            ("README.md", "text"),
        ] {
            assert_eq!(for_path(Path::new(path)), language, "{path}");
        }
    }
}
