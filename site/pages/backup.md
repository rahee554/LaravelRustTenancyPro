title: Backup and restore
description: Back one tenant up and restore it, what a restore checks first, and where the files of a tenant are.

# Backup and restore
> Back up one tenant without touching the others, and put it back the same way.

{{state:backup-mysql}}

## Set it up {#setup}
1. Install `mysqldump` and `mysql` from Oracle's MySQL client tools on the computer that runs the commands. A dump from a newer MariaDB `mysqldump` starts with a line that restore refuses.
2. Decide where backups go. Without a setting they go into the tenant's own folder, `storage/tenants/<id>/backups/`, which is on the same disk as the data. To keep them elsewhere, set `TENANCY_PRO_BACKUP_DIR` to the absolute path of an existing folder that the application can write to and visitors cannot reach.
3. If a large tenant needs more than half an hour, raise `TENANCY_PRO_BACKUP_TIMEOUT`. A tool that takes longer is stopped.

The database password goes to the tools in a private file, not on the command line or in the environment.

## Back up {#make}
```shell
cargo run -- tenant:backup acme
```

The command prints the name of the file, which holds the tenant's id and the time. Stored routines, triggers and events are left out unless you set `TENANCY_PRO_BACKUP_ROUTINES=true`.

## Restore {#restore}
```shell
cargo run -- tenant:suspend acme
# Wait until running servers have forgotten the tenant: TENANCY_PRO_CACHE_TTL, 300 seconds by default.
cargo run -- tenant:restore acme BACKUP_FILE_NAME --confirm=acme
cargo run -- tenant:activate acme
```

Before anything is loaded, the command:

1. compares `--confirm` with the tenant's id;
2. checks that the tenant exists, is not the central database, and is not active;
3. reads the whole file and refuses one it does not fully understand, or that names another database;
4. backs up the current data. If that fails, nothing is restored.

:::note
**A MySQL or MariaDB restore can stop half way.** A dump is not loaded in one transaction. If the client fails or you stop it, the database can hold part of the old and part of the new data. The message says so and names the backup made in step 4. Restore that one, or run the same restore again.
:::

Some dumps are refused on purpose:
- One that was edited by hand, or not written by `mysqldump`.
- One with stored routines, triggers or events, unless you add `--allow-routines`. Their code runs later with the tenant's rights, so do this only for a file you trust.
- One made over a connection that is not utf8.

`--live` restores an active tenant. `--force` skips only the check of the database name in the dump's header comment: a dump that writes to another database is still refused. `--no-backup` skips step 4. You need none of them in normal use.

## SQLite and PostgreSQL {#other-engines}
{{state:backup-files}}

The two commands stay the same. For SQLite the file is a copy made while the database is in use. For PostgreSQL the tools are `pg_dump` and `pg_restore`. If a restore fails, the earlier data stays in place.

## One folder per tenant {#folder}
{{state:tenant-folder}}

<figure>
<svg class="dia" viewBox="0 0 440 262" role="img" aria-labelledby="fold-t fold-d"><title id="fold-t">What is in the folder of one tenant</title><desc id="fold-d">The folder storage/tenants/acme has three folders. files is the tenant's disk, and the only one your application code can open through it. database holds the SQLite file. backups holds what tenant:backup writes, and stays when the tenant is dropped.</desc>
<text x="0" y="18" class="m b">storage/tenants/acme/</text>
<path class="ln" d="M12 30V229H40M12 69H40M12 149H40"/>
<rect class="hot" x="40" y="44" width="124" height="50" rx="4"/><text x="102" y="75" text-anchor="middle" class="on b">files/</text><text x="180" y="54" class="b">The tenant's disk</text><text x="180" y="75" class="s">The only part your code can</text><text x="180" y="94" class="s">open with tenant_disk</text>
<rect class="dark" x="40" y="124" width="124" height="50" rx="4"/><text x="102" y="155" text-anchor="middle" class="inv b">database/</text><text x="180" y="134" class="b">Its SQLite file</text><text x="180" y="155" class="s">Not used for tenants on a</text><text x="180" y="174" class="s">database server</text>
<rect class="dark" x="40" y="204" width="124" height="50" rx="4"/><text x="102" y="235" text-anchor="middle" class="inv b">backups/</text><text x="180" y="214" class="b">What tenant:backup writes</text><text x="180" y="235" class="s">Stays when the tenant is</text><text x="180" y="254" class="s">dropped</text>
</svg>
</figure>

The disk starts at `files/` and not at the tenant's folder, so an upload with a crafted path cannot reach the database or the backups.

An earlier build kept the files directly in `storage/tenants/<id>/`. If you have such files, move them into `files/` yourself. [CHANGELOG.md](repo:CHANGELOG.md) has the steps.

## Moving a tenant to another engine {#convert}
{{state:copy-convert}}

A dump of one engine cannot be restored on another.
