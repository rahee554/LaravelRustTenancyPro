# ADR-0016: modules, migrations and tenant types in one JSON file

Status: proposed. Builds on ADR-0003 (migrations per module) and D-001 to D-007.

## Context

An ERP has one codebase and several kinds of customer. Each kind needs its own tables, and sometimes
only a column more. Until now the modules were written in Rust, one migration folder each. There was
no kind of tenant, and a migration could depend on one module only.

## Decision

One JSON file names the modules, the migrations and seeders of each, and the types of tenant.
`AppModules::from_json` reads it together with the application's migrations and seeders and gives the
three values that every stack already takes. The Rust way stays. The guide is `docs/MODULES.md`.

- **The file names, Rust defines.** `include_str!` puts the file into the program, so it always fits the
  migrations of that program.
- **Everything is checked at the start, nothing is guessed.** An unknown or repeated field, an unknown
  name, a migration that no module names or that two name, and a circle of needs stop the start. The
  message names the entry and says what to write.
- **`with`.** A migration can need other modules too. It is selected when all are on. A tenant that turns
  on the last of them gets it then.
- **The framework's order stays: by name.** We do not sort by module. A new tenant and an old one then
  run the same order. The file is refused when its lists or a `with` contradict that order. A module that
  runs before one it needs is only a note, because a need may be added later.
- **A type is a list of modules.** The central table `tenant_types` holds one row for each tenant that has
  a type. The modules stay where they were, in `tenant_modules`.
- **Turning a module off is stored** (`tenant_module_exceptions`). Otherwise it would look the same as a
  module that the file added later, and the next plan would turn it on again. A module more than the type
  is not stored: it is what is on and not from the type.
- **A change of type only adds.** It runs in one transaction under a lock on the tenant's row. The caller
  sends what its plan showed; if that is no longer true, nothing is written.
- **Order of what wins:** the rule `always`, then an exception, then the type.
- **The console can change a rule only.** A row is stored where it differs from the file, so choosing the
  file's rule removes it.
- **A change of the file changes no tenant.** `tenant:module:plan` lists what each one lacks, and
  `--save` turns it on.

## Rejected

- Modules or types that the console can edit: the program would then not fit its own tables.
- Applying a changed type at the start: a deploy would change every tenant without anybody seeing it.
- Dropping tables or columns when a type changes: it deletes data.
- Refusing the start when a tenant has a removed module: the start would read every tenant, and one
  tenant could stop all others. The plan reports it, and that tenant gets no migrations until it is fixed.

## Consequences

- A migration is known by its name. It can move between modules, but its file must not be renamed.
- Default data is recorded for each module, not each seeder. A seeder added later does not run for
  tenants that have the module's data already.
- Code that copies or converts a tenant must copy its rows of both new tables too.
