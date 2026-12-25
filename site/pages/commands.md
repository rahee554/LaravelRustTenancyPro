title: Commands
description: Every TenancyPro console command with its options, what it refuses and an example.

# Commands
> Run them through your application: `cargo run -- <command>` while you develop, `./app <command>` in production.

They are there once your application has registered the crate's provider and its [database backend](/getting-started/#wiring). A command that needs something you did not register stops with an error and changes nothing.

Most commands that destroy data ask you to repeat the tenant's id in `--confirm`. `tenant:purge-due --execute` does not ask, see [delete](#delete) below. Commands that change nothing say so below.

## Create and look up tenants {#tenants}
:::cmd
### `tenant:create <id> --domain=<host> --database=<name>` {#tenant-create}
Creates the tenant, its database and its core tables, and leaves it inactive. [What happens in which order](/operations/#create).

| Option | Meaning |
|---|---|
| `--host=<host[:port]>` | The database server. It must be the admin connection's server, or the command is refused |
| `--username`, `--password-file` | Stores the login and password of a database user you made yourself. It does not create the user. Use both or neither. [Database users](/security/#database-users) |
:::

:::cmd
### `tenant:list` {#tenant-list}
Lists all tenants with their state. Changes nothing.
:::

:::cmd
### `tenant:show <id>` {#tenant-show}
Shows one tenant. Changes nothing and never prints a password.
:::

:::cmd
### `tenant:activate <id>` and `tenant:suspend <id>` {#tenant-status}
Switch a tenant on or off. Activating a tenant also cancels its scheduled deletion. A running server can take up to `TENANCY_PRO_CACHE_TTL` seconds to notice. With `--connection=<name>` you name the central connection.
:::

:::cmd
### `tenant:maintenance on|off [id]` and `tenant:maintenance status` {#tenant-maintenance}
Answers 503 for a while without changing the tenant's state. `status` takes no id, `--all` or `--central`: it lists every entry. [Maintenance](/operations/#maintenance) has examples.

| Option | Meaning |
|---|---|
| `--all`, `--central` | Every tenant, or your central application, instead of one id |
| `--message=<text>` | Shown to visitors, 500 characters at most |
| `--retry-after=<seconds>` | 60 unless you set it, 604,800 at most |
| `--confirm=<id>` | Needed for `on`: the id, `all` or `central` |
:::

## Migrations, modules and starting data {#migrations}
:::cmd
### `tenant:migrate --domain=<host>` {#tenant-migrate}
Runs the pending migrations of the tenant's modules. `--dry-run` lists them and runs nothing.
:::

:::cmd
### `tenant:migrate-status [id]` {#tenant-migrate-status}
Shows which migrations ran, for one tenant or for all. Changes nothing.
:::

:::cmd
### `tenant:module:enable <id> <module>` {#tenant-module}
Gives a tenant a module. Run `tenant:migrate` afterwards to create its tables. `--by=<name>` records who did it. `tenant:module:disable <id> <module>` takes it away again and keeps its tables and data.
:::

:::cmd
### `tenant:seed --domain=<host> --module=<module>` {#tenant-seed}
Runs a module's seeder once. A second run says `Already seeded` and does nothing.
:::

:::cmd
### `tenancy:check` {#tenancy-check}
Lists migrations and seeders that still have to run, for the central database and every tenant, or for one with `--domain=<host>`. Changes nothing.
:::

## For several tenants {#several}
:::cmd
### `tenant:run <command> [-- <arguments>]` {#tenant-run}
Runs one of your own commands inside each tenant. Only commands you registered in `TenantCommands` are accepted. Without `--tenant`, tenants that are not active or are in maintenance are skipped. It ends with an error when one tenant failed.

| Option | Meaning |
|---|---|
| `--tenant=<id>` | Only this tenant. Repeat it for several |
| `--stop-on-failure` | Start no other tenant after one fails |
| `--concurrency=<number>` | How many run at the same time: 1 unless you set it, 64 at most |
:::

{{state:all-tenants}}

## Delete a tenant {#delete}
:::cmd
### `tenant:schedule-drop <id> --confirm=<id>` {#tenant-schedule-drop}
Marks a tenant for deletion. `--days=<number>` sets the waiting time: 30 unless you set it, from 1 to 3,650. `--cancel` takes the mark away.
:::

:::cmd
### `tenant:purge-due` {#tenant-purge-due}
Shows the tenants whose waiting time is over. Without `--execute` it changes nothing. With `--execute` it drops the due tenants and does not ask for `--confirm`. It backs each one up first, and keeps a tenant whose backup fails. `--no-backup` leaves the backup out. It skips a tenant that is active, is gone, or is the central database, and it cancels the schedule of an active tenant. It reads the schedule again before the drop, so a schedule removed meanwhile stops it.
:::

:::cmd
### `tenant:drop <id> --confirm=<id>` {#tenant-drop}
Drops the database and the record of a tenant at once, **without a backup**. Refuses an active tenant and the central database.
:::

## Back up and restore {#backup}
:::cmd
### `tenant:backup <id>` {#tenant-backup}
Writes one tenant's database to a file. [Set it up](/backup/#setup) first.
:::

:::cmd
### `tenant:restore <id> <file> --confirm=<id>` {#tenant-restore}
Checks the file, backs up the current data and then replaces it. [What it checks](/backup/#restore).

| Option | Meaning |
|---|---|
| `--allow-routines` | Accept a dump with stored routines, triggers or events |
| `--force` | Skip only the check of the database name in the dump's header comment. A dump that writes to another database is still refused |
| `--live` | Restore while the tenant is active |
| `--no-backup` | Do not back up the current data first. Not together with `--live` |
:::

## Database servers {#servers}
:::cmd
### `tenancy:server-list`, `tenancy:server-show <host>` and `tenancy:server-status` {#server-commands}
List the servers your tenants are on, or show one. `server-status` pings the admin connection's server and ends with an error when it does not answer. For the other servers it only warns, and still exits with 0. They change nothing and never print a password.
:::

## The framework's own commands {#framework}
`migrate`, `migrate:status`, `migrate:fresh` and `db:seed` work on the central database, and need its name:

```shell
cargo run -- migrate --database=mysql
```

`mysql` is the value of your `DB_CONNECTION`. Without it the command stops and changes nothing, because outside a tenant the default connection refuses every query.

`queue:failed`, `queue:retry all` and `queue:flush` act on the jobs of every tenant.
