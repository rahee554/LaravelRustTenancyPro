title: Overview
description: What TenancyPro does, the words it uses, what it keeps apart and what it does not.

# Overview
> TenancyPro lets one Laravel Rust application serve many customers, called tenants. Each tenant has its own database, so the data of one customer is never in the same tables as the data of another.

:::note
**Beta.** Version 0.1.0-beta.1 is on crates.io. Add that exact version; Cargo does not pick a pre-release for `"0.1"`. It needs Laravel Rust 0.5.0 and Rust 1.99 or later. [Status and roadmap](/roadmap/) says what has been tested and how.
:::

## What it does {#overview}
A request arrives for `acme.example.com`. TenancyPro looks that name up in a central database, finds the tenant that owns it, and runs the rest of the request on that tenant's database connection. Your handlers and models use the default connection, as they would in an application with one customer.

When the name belongs to nobody, or the tenant is switched off, the answer is a 404. The request does not continue on the central database.

Around that, the crate gives you the work that comes with having many databases: creating and deleting tenants, running migrations in each one, keeping jobs, cache, files and sessions apart, and backing up one tenant without touching the rest.

## How it is put together {#model}
<figure>
<svg class="dia" viewBox="0 0 440 304" role="img" aria-labelledby="model-t model-d"><title id="model-t">One application, a central database and one database per tenant</title><desc id="model-d">The application asks the central database which tenant owns the host of a request. It then opens a connection to the database of that tenant only. The other tenant databases are not touched.</desc>
<text x="95" y="18" text-anchor="middle" class="m">acme.example.com</text>
<path class="hotln" d="M95 28V56"/>
<rect class="box" x="0" y="56" width="190" height="70" rx="4"/><text x="95" y="87" text-anchor="middle" class="b">Your application</text><text x="95" y="108" text-anchor="middle" class="s">with TenancyPro</text>
<path class="ln" d="M95 126V206"/><text x="105" y="172" class="s">Which tenant?</text>
<path class="box" d="M10 218a85 12 0 0 1 170 0v56a85 12 0 0 1-170 0z"/><path class="ln" d="M10 218a85 12 0 0 0 170 0"/><text x="95" y="262" text-anchor="middle" class="b">Central database</text>
<path class="hotln" d="M190 91H247"/>
<path class="dark" d="M280 26a80 11 0 0 1 160 0v28a80 11 0 0 1-160 0z"/><text x="360" y="46" text-anchor="middle" class="inv b">globex</text>
<path class="hot" d="M247 70a80 11 0 0 0 160 0v32a80 11 0 0 1-160 0z"/><text x="327" y="102" text-anchor="middle" class="on b">acme</text>
<path class="dark" d="M280 118a80 11 0 0 0 160 0v32a80 11 0 0 1-160 0z"/>
<path class="dark" d="M280 166a80 11 0 0 0 160 0v32a80 11 0 0 1-160 0z"/>
<text x="360" y="236" text-anchor="middle" class="s">Tenant databases</text>
</svg>
<figcaption>The central database knows who the tenants are. It never holds their data.</figcaption>
</figure>

**The central database** holds the list of tenants, their domains, the modules each one has enabled, and tables that belong to nobody in particular, such as the job queue.

**Each tenant database** holds the business data of one customer, and that customer's sessions and cache.

**Your application** decides what a tenant can do. You register routes, migrations and modules; TenancyPro makes sure they run in the right place.

## What is kept apart {#isolation}
- Database queries, sessions and the database cache, because they run on the tenant's own connection.
- Jobs, files, mail settings, broadcast channels, rate limits and log lines, through helpers that put the tenant in the job, the folder, the channel name, the counter or the line. See [Jobs, cache, files and mail](/guide/resources/).

Some parts of the framework are shared and stay shared, such as search indexes and SMS senders. The [security page](/security/#not-isolated) lists them.

## Where to go next {#next}
- New application: [install it and create a first tenant](/getting-started/).
- Application that already has customers in one database: [convert it](/guide/existing-app/).
- How a tenant is found: [requests and routes](/guide/requests/).
- Different features for different tenants: [modules and migrations](/guide/modules/).
- Every command: [command reference](/commands/).
- Every setting: [settings reference](/configuration/).
- What you have to set and which risks remain: [security and isolation](/security/).
- Something went wrong: [troubleshooting](/troubleshooting/).
- What is finished and what is not: [status and roadmap](/roadmap/).

## Words used here {#words}
Tenant :: One customer of your application, with its own database and its own domain.
Central database :: The shared database with the list of tenants, their domains and their modules.
Domain :: The host name a tenant uses, such as `shop.example.com`. It is compared in lower case, without a port.
Module :: A group of features, such as invoicing. A tenant enables the modules it needs.
Migration :: Code that changes the tables of a database. A tenant runs only the migrations of its own modules.
Seeder :: Code that adds starting data. Central and tenant seeders are separate.
Strict mode :: The setting that refuses unsafe settings and work without a tenant. It is on by default.
Pool :: The open database connections kept for one tenant.
`Secret` :: A value, such as a password, that prints as `[redacted]`.

## Questions {#faq}
### Can an unknown domain ever reach the central database?
Your tenant routes cannot. They answer 404 before the handler runs. Outside a tenant, a query that does not name a connection is refused as well, so a forgotten setting shows up as an error and not as the wrong data.

### Can one tenant read another tenant's data?
Each tenant's queries run on its own connection, and tests on real servers check it with two tenants at the same time. If you want the database server to enforce it too, give each tenant [its own database user](/security/#database-users).

### Do I need MySQL to try it?
No. The example application in `examples/basic` uses SQLite files and needs no server. The commands that create and migrate tenants are made for MySQL and MariaDB.

### Why does a disabled module keep its tables?
Removing them would delete data. Disabling a module hides it and stops its later migrations.

### Can every tenant share one database?
Not today. Every tenant needs its own. [Databases](/databases/#shared) explains what happens if you try.

### Is there a tinker command?
No. Rust is compiled, so the framework has nothing that runs a line of code at a prompt. Use a small command, a test or a [module seeder](/guide/modules/#seeders).

## Set it up with a coding agent {#ai}
The repository has a runbook written for coding agents. It has numbered steps, exact file contents and the expected result of each step: [AGENT-SETUP.md](repo:docs/AGENT-SETUP.md). The rules that agent-written tenant code must follow are in [AI-GUIDE.md](repo:docs/AI-GUIDE.md).

## Contribute {#contributing}
Read [CONTRIBUTING.md](repo:CONTRIBUTING.md) for the setup and the checks a change has to pass. Report a security problem in private, as [SECURITY.md](repo:SECURITY.md) describes, and not in a public issue.
