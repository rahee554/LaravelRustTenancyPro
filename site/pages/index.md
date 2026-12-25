title: TenancyPro: a database for every tenant, in Laravel Rust
description: TenancyPro is a multitenancy crate for Laravel Rust. Every customer gets its own database, and a request that belongs to nobody is refused.

<section class="hero">
<div>
<h1>Every tenant gets its own database.</h1>
<p class="lead">TenancyPro is a crate for Laravel Rust applications that serve many customers. It finds the customer a request is for, connects it to that customer's database, and refuses it when there is none.</p>
<p class="early">Beta: version 0.1.0-beta.1 is on crates.io, and its interface can still change before 0.1.0.</p>
<p class="go"><a class="lit" href="/getting-started/">Set it up</a><a href="/roadmap/">See what works today</a></p>
</div>
<div class="demo">
<fieldset>
<legend>Send a request to</legend>
<label><input type="radio" name="ask" id="ask-acme" checked>acme.example.com</label>
<label><input type="radio" name="ask" id="ask-globex">globex.example.com</label>
<label><input type="radio" name="ask" id="ask-none">nobody.example.com</label>
</fieldset>
<svg class="stack" viewBox="0 0 400 262" role="img" aria-label="A stack of four tenant databases. Only the database of the chosen tenant is used.">
<g class="t"><path class="disk" d="M50 24a150 20 0 0 1 300 0v36a150 20 0 0 1-300 0z"/></g>
<g class="t t-acme"><path class="disk" d="M50 74a150 20 0 0 0 300 0v40a150 20 0 0 1-300 0z"/><text x="200" y="120" text-anchor="middle">acme</text></g>
<g class="t t-globex"><path class="disk" d="M50 128a150 20 0 0 0 300 0v40a150 20 0 0 1-300 0z"/><text x="200" y="174" text-anchor="middle">globex</text></g>
<g class="t"><path class="disk" d="M50 182a150 20 0 0 0 300 0v40a150 20 0 0 1-300 0z"/></g>
</svg>
<div class="answer" aria-live="polite">
<div class="a-acme">200 {"tenant":"acme","company_name":"Acme Corporation"}<span>Read from the acme database. No other one was opened.</span></div>
<div class="a-globex">200 {"tenant":"globex","company_name":"Globex Industries"}<span>The same route and the same code, on the globex database.</span></div>
<div class="a-none">404<span>Nobody owns this name. The handler does not run and no database is guessed.</span></div>
</div>
</div>
</section>

:::band
## How a request finds its database {#how}
<div class="split">
<div>
<ol>
<li><strong>Read the name.</strong> The tenant comes from the host, or from the path, a header, a query value or the origin if you choose so.</li>
<li><strong>Look it up.</strong> The central database knows which tenant owns the name and whether it is active. The answer is remembered for a few minutes.</li>
<li><strong>Refuse or go on.</strong> An unknown or switched-off tenant is a 404. When the lookup itself fails, it is a 503. Neither reaches your code.</li>
<li><strong>Connect.</strong> The rest of the request uses that tenant's database as its default connection. Your handlers and models need no tenant id.</li>
</ol>
<p><a href="/guide/requests/">Requests and routes in detail</a></p>
</div>
<figure>
<svg class="dia" viewBox="0 0 440 372" role="img" aria-labelledby="how-t how-d"><title id="how-t">From a request to one tenant's database</title><desc id="how-d">A request for acme.example.com is looked up in the central database. When nobody owns the name, the answer is 404. Otherwise your handler runs, connected to the acme database only.</desc>
<rect class="box" x="0" y="2" width="230" height="48" rx="4"/><text x="115" y="31" text-anchor="middle" class="m">acme.example.com</text>
<path class="hotln" d="M115 50V94"/>
<path class="box" d="M20 106a95 12 0 0 1 190 0v50a95 12 0 0 1-190 0z"/><path class="ln" d="M20 106a95 12 0 0 0 190 0"/><text x="115" y="148" text-anchor="middle" class="b">Central database</text>
<path class="ln" d="M210 134H276"/><rect class="box" x="276" y="110" width="164" height="48" rx="4"/><text x="358" y="139" text-anchor="middle" class="b">404 or 503</text>
<text x="276" y="182" class="s">No such tenant,</text><text x="276" y="201" class="s">or the lookup failed</text>
<path class="hotln" d="M115 168V226"/>
<rect class="box" x="0" y="226" width="230" height="48" rx="4"/><text x="115" y="255" text-anchor="middle" class="b">Your handler</text>
<path class="hotln" d="M115 274V318"/>
<path class="hot" d="M20 306a95 12 0 0 0 190 0v40a95 12 0 0 1-190 0z"/><text x="115" y="346" text-anchor="middle" class="on b">acme</text>
<path class="dark" d="M250 306a95 12 0 0 0 190 0v40a95 12 0 0 1-190 0z"/><text x="345" y="346" text-anchor="middle" class="inv b">globex</text>
<text x="345" y="296" text-anchor="middle" class="s">Not opened</text>
</svg>
</figure>
</div>
:::

:::band
## What has been shown to work {#evidence}
These are the most telling runs. The [full list](/roadmap/#runs) says what each one does not prove.

{{runs:4}}
:::

:::band
## What is done, and what is not {#status}
Status of {{updated}}.

<div class="three">
<div>
<h3><span class="state achieved">Achieved</span></h3>
{{names:achieved}}
</div>
<div>
<h3><span class="state in-progress">In progress</span></h3>
{{names:in-progress}}
</div>
<div>
<h3><span class="state planned">Planned</span></h3>
{{names:planned}}
</div>
</div>

[The status page](/roadmap/) names the test behind each finished feature. Looking for the other tenancy package? Here is [an honest comparison](/comparison/).
:::

:::band
## Your tenants' databases {#databases}
| Database | Tested on | What you get today |
|---|---|---|
| [MySQL](/databases/#mysql) | 8.4 | All commands, backup and restore, and a database user per tenant if you want one |
| [MariaDB](/databases/#mariadb) | 10.4 | All commands, backup and restore. No database user per tenant |
| [PostgreSQL](/databases/#postgresql) | 16 | Tenant connections and a role per tenant. Your application creates and migrates the databases |
| [SQLite](/databases/#sqlite) | Files | A file per tenant. Your application creates and migrates the files |
:::

:::band
## Set it up {#start}
You need Rust 1.99, a Laravel Rust 0.5.0 application, and a MySQL or MariaDB server. These are the main steps. The [installation guide](/getting-started/) has the complete files.

1. Copy the [repository](https://github.com/rahee554/LaravelRustTenancyPro) next to your application and add the crate by path:
   ```toml Cargo.toml
   laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["mysql"] }
   ```
2. Add `src/tenancy.rs`, which names your modules and your tenant routes, and [connect it in `main.rs`](/getting-started/#wiring).
3. Create the central tables, and then the first tenant:
   ```shell
   cargo run -- migrate --database=mysql
   cargo run -- tenant:create acme --domain=acme.example.com --database=tenant_acme
   cargo run -- tenant:activate acme
   ```
4. Ask for a page of the tenant, and for one of nobody:
   ```shell
   curl -i -H "Host: acme.example.com" http://127.0.0.1:PORT/orders
   curl -i -H "Host: nobody.example.com" http://127.0.0.1:PORT/orders
   ```

The first request reaches your handler on the tenant's connection. The sample's answer is fixed text, so it does not show the tenant's data. The second is a 404.
:::

:::band
## Before you decide {#limits}
- Nobody outside the project has reviewed the code yet.
- Every tenant needs its own database. Tenants cannot share one.
- The passwords of tenant databases can be read by anyone who can read the central database.
- Search indexes, workflows and SMS senders of the framework are shared by all tenants.

[Security and isolation](/security/) has the settings you must use and the risks that stay with you.
:::
