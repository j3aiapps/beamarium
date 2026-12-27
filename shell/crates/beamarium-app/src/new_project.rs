//! What a new project starts with. The files are written here, not by `mix new` or
//! `rebar3 new`, so making a project needs no toolchain and gives the same files every time.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    /// A Mix project with an application and a supervisor.
    ElixirApp,
    /// A Mix project with one module.
    ElixirLibrary,
    /// A rebar3 application with a supervisor.
    ErlangApp,
}

impl Template {
    pub const ALL: [Template; 3] = [
        Template::ElixirApp,
        Template::ElixirLibrary,
        Template::ErlangApp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Template::ElixirApp => "Elixir app",
            Template::ElixirLibrary => "Elixir library",
            Template::ErlangApp => "Erlang app",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Template::ElixirApp => "A Mix project with an application and a supervisor.",
            Template::ElixirLibrary => "A Mix project with one module and its test.",
            Template::ErlangApp => "A rebar3 application with a supervisor.",
        }
    }

    /// The file to show once the project is open.
    pub fn main_file(self, name: &str) -> PathBuf {
        match self {
            Template::ElixirApp | Template::ElixirLibrary => format!("lib/{name}.ex").into(),
            Template::ErlangApp => format!("src/{name}_app.erl").into(),
        }
    }
}

/// Why `name` cannot name a project, if it cannot. A name is an atom and a folder at once:
/// a lowercase letter, then lowercase letters, digits and underscores.
pub fn name_error(name: &str) -> Option<&'static str> {
    let mut chars = name.chars();
    match chars.next() {
        None => Some("Give the project a name."),
        Some(first) if !first.is_ascii_lowercase() => {
            Some("The name starts with a lowercase letter.")
        }
        _ if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') => {
            Some("The name has only lowercase letters, digits and underscores.")
        }
        _ => None,
    }
}

/// `my_app` as a module's name, `MyApp`.
fn module(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// The files of a new project, as paths under its folder and their text.
pub fn files(template: Template, name: &str) -> Vec<(PathBuf, String)> {
    let m = module(name);
    let files: Vec<(String, String)> = match template {
        Template::ElixirApp | Template::ElixirLibrary => {
            let app = template == Template::ElixirApp;
            let application = match app {
                true => format!(",\n      mod: {{{m}.Application, []}}"),
                false => String::new(),
            };
            let mut files = vec![
                (
                    "mix.exs".into(),
                    format!(
                        r#"defmodule {m}.MixProject do
  use Mix.Project

  def project do
    [
      app: :{name},
      version: "0.1.0",
      elixir: "~> 1.15",
      start_permanent: Mix.env() == :prod,
      deps: deps()
    ]
  end

  # Run "mix help compile.app" to learn about applications.
  def application do
    [
      extra_applications: [:logger]{application}
    ]
  end

  # Run "mix help deps" to learn about dependencies.
  defp deps do
    []
  end
end
"#
                    ),
                ),
                (
                    ".formatter.exs".into(),
                    "# Used by \"mix format\"\n[\n  inputs: [\"{mix,.formatter}.exs\", \"{config,lib,test}/**/*.{ex,exs}\"]\n]\n".into(),
                ),
                (
                    ".gitignore".into(),
                    format!("/_build/\n/cover/\n/deps/\n/doc/\n/.fetch\nerl_crash.dump\n*.ez\n{name}-*.tar\n/tmp/\n"),
                ),
                (
                    "README.md".into(),
                    format!("# {m}\n\nRun the tests with `mix test`.\n"),
                ),
                (
                    format!("lib/{name}.ex"),
                    format!(
                        r#"defmodule {m} do
  @moduledoc """
  Documentation for `{m}`.
  """

  @doc """
  Hello world.

  ## Examples

      iex> {m}.hello()
      :world

  """
  def hello do
    :world
  end
end
"#
                    ),
                ),
                ("test/test_helper.exs".into(), "ExUnit.start()\n".into()),
                (
                    format!("test/{name}_test.exs"),
                    format!(
                        r#"defmodule {m}Test do
  use ExUnit.Case
  doctest {m}

  test "greets the world" do
    assert {m}.hello() == :world
  end
end
"#
                    ),
                ),
            ];
            if app {
                files.push((
                    format!("lib/{name}/application.ex"),
                    format!(
                        r#"defmodule {m}.Application do
  # See https://hexdocs.pm/elixir/Application.html
  # for more information on OTP Applications
  @moduledoc false

  use Application

  @impl true
  def start(_type, _args) do
    children = [
      # Starts a worker by calling: {m}.Worker.start_link(arg)
      # {{{m}.Worker, arg}}
    ]

    # See https://hexdocs.pm/elixir/Supervisor.html
    # for other strategies and supported options
    opts = [strategy: :one_for_one, name: {m}.Supervisor]
    Supervisor.start_link(children, opts)
  end
end
"#
                    ),
                ));
            }
            files
        }
        Template::ErlangApp => vec![
            (
                "rebar.config".into(),
                format!(
                    "{{erl_opts, [debug_info]}}.\n{{deps, []}}.\n\n{{shell, [\n    {{apps, [{name}]}}\n]}}.\n"
                ),
            ),
            (
                ".gitignore".into(),
                "_build/\n_checkouts/\n.rebar3/\nrebar3.crashdump\nerl_crash.dump\n*.beam\n".into(),
            ),
            (
                "README.md".into(),
                format!("# {name}\n\nAn OTP application.\n\nBuild it with `rebar3 compile`.\n"),
            ),
            (
                format!("src/{name}.app.src"),
                format!(
                    r#"{{application, {name}, [
    {{description, "An OTP application"}},
    {{vsn, "0.1.0"}},
    {{registered, []}},
    {{mod, {{{name}_app, []}}}},
    {{applications, [
        kernel,
        stdlib
    ]}},
    {{env, []}},
    {{modules, []}},
    {{licenses, []}},
    {{links, []}}
]}}.
"#
                ),
            ),
            (
                format!("src/{name}_app.erl"),
                format!(
                    r#"%%%-------------------------------------------------------------------
%% @doc {name} public API
%% @end
%%%-------------------------------------------------------------------

-module({name}_app).

-behaviour(application).

-export([start/2, stop/1]).

start(_StartType, _StartArgs) ->
    {name}_sup:start_link().

stop(_State) ->
    ok.
"#
                ),
            ),
            (
                format!("src/{name}_sup.erl"),
                format!(
                    r#"%%%-------------------------------------------------------------------
%% @doc {name} top level supervisor.
%% @end
%%%-------------------------------------------------------------------

-module({name}_sup).

-behaviour(supervisor).

-export([start_link/0]).

-export([init/1]).

-define(SERVER, ?MODULE).

start_link() ->
    supervisor:start_link({{local, ?SERVER}}, ?MODULE, []).

init([]) ->
    SupFlags = #{{
        strategy => one_for_all,
        intensity => 0,
        period => 1
    }},
    ChildSpecs = [],
    {{ok, {{SupFlags, ChildSpecs}}}}.
"#
                ),
            ),
        ],
    };
    files
        .into_iter()
        .map(|(path, text)| (PathBuf::from(path), text))
        .collect()
}

/// Makes the project `name` in a new folder under `location`, and gives the folder. It
/// never writes into a folder that is there already.
pub fn create(template: Template, name: &str, location: &Path) -> Result<PathBuf, String> {
    if let Some(error) = name_error(name) {
        return Err(error.into());
    }
    if !location.is_dir() {
        return Err(format!("{} is not a folder.", location.display()));
    }
    let folder = location.join(name);
    if folder.exists() {
        return Err(format!("{} is there already.", folder.display()));
    }
    let write = || -> std::io::Result<()> {
        for (path, text) in files(template, name) {
            let path = folder.join(path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, text)?;
        }
        Ok(())
    };
    write().map_err(|e| format!("Cannot make {}: {e}", folder.display()))?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_lowercase_atom() {
        for good in ["a", "my_app", "app2", "a_b_c"] {
            assert_eq!(name_error(good), None, "{good}");
        }
        for bad in ["", "MyApp", "2app", "_app", "my-app", "my app", "café"] {
            assert!(name_error(bad).is_some(), "{bad}");
        }
        assert_eq!(module("my_cool_app"), "MyCoolApp");
    }

    #[test]
    fn each_template_writes_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let read = |folder: &Path, path: &str| std::fs::read_to_string(folder.join(path)).unwrap();

        let app = create(Template::ElixirApp, "my_app", dir.path()).unwrap();
        assert!(read(&app, "mix.exs").contains("mod: {MyApp.Application, []}"));
        assert!(read(&app, "mix.exs").contains("app: :my_app"));
        assert!(read(&app, "lib/my_app/application.ex").contains("name: MyApp.Supervisor"));
        assert!(read(&app, "lib/my_app/application.ex").contains("# {MyApp.Worker, arg}"));
        assert!(read(&app, "test/my_app_test.exs").contains("doctest MyApp"));
        assert!(app.join(Template::ElixirApp.main_file("my_app")).is_file());

        let lib = create(Template::ElixirLibrary, "my_lib", dir.path()).unwrap();
        assert!(!read(&lib, "mix.exs").contains("mod:"));
        assert!(!lib.join("lib/my_lib/application.ex").exists());

        let erl = create(Template::ErlangApp, "my_erl", dir.path()).unwrap();
        assert!(read(&erl, "src/my_erl.app.src").contains("{mod, {my_erl_app, []}}"));
        assert!(read(&erl, "src/my_erl_sup.erl").contains("SupFlags = #{\n"));
        assert!(read(&erl, "src/my_erl_sup.erl").contains("{ok, {SupFlags, ChildSpecs}}."));
        assert!(erl.join(Template::ErlangApp.main_file("my_erl")).is_file());
    }

    #[test]
    fn a_folder_that_is_there_is_never_written_into() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("taken")).unwrap();
        let error = create(Template::ElixirApp, "taken", dir.path()).unwrap_err();
        assert!(error.contains("is there already"));
        assert!(
            std::fs::read_dir(dir.path().join("taken"))
                .unwrap()
                .next()
                .is_none()
        );
        assert!(create(Template::ElixirApp, "Bad", dir.path()).is_err());
        assert!(create(Template::ElixirApp, "ok", &dir.path().join("missing")).is_err());
    }
}
