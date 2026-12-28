---
name: phoenix-ecto
description: Work on Phoenix, LiveView and Ecto code. Use for routes, controllers, LiveViews, components, channels, schemas, changesets, queries and migrations.
---

# Phoenix and Ecto

Check the versions in `mix.lock` first, since Phoenix 1.7 and 1.8 and LiveView 1.x differ from older ones. Use `module_docs` for the exact version when the node is up. Then copy the style of the nearest existing module.

## Boundaries

- Web modules call context modules. Queries and `Repo` calls stay in the contexts.
- Authorize in the context or in `on_mount`, for each action. A hidden button protects nothing: `handle_event` can be called by anyone connected.
- If the project uses scopes (Phoenix 1.8), pass the scope as the first argument and filter by it.

## LiveView

- `mount` runs twice: once for the page, once when connected. Put subscriptions and timers under `if connected?(socket)`.
- Load by URL in `handle_params`, so links and the back button work.
- Use streams for long lists, and `assign_async` for slow loads.
- Give every form `id`, `phx-change` and `phx-submit`, and build it with `to_form/2`.
- Do not keep whole datasets in assigns. They live in the process's memory for each open tab.

## Ecto

- `cast` only the fields a user may set. Set owner and role fields by code.
- Back each uniqueness or reference check with a database constraint and `unique_constraint` or `foreign_key_constraint`. A check without one loses races.
- Preload what the template uses. A query in a loop is an N+1.
- Pin values with `^`. Never build a `fragment` from a string with user input in it.
- Use `Ecto.Multi` or `Repo.transact` for changes that belong together. Keep slow work such as HTTP calls out of the transaction.

## Migrations

Make them with `mix ecto.gen.migration name`. Never edit one that has run elsewhere. On a big table:

- Add an index with `concurrently: true`, plus `@disable_ddl_transaction true` and `@disable_migration_lock true`.
- Add a column first, fill it in batches, then make it required.
- Remove a column from the schema and deploy before the migration that drops it.

Running or rolling back a migration changes the user's database. Say which database before you ask to run it.
