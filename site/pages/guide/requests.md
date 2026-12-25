title: Requests and routes
description: How a request finds its tenant database, when it is refused, and how to choose the resolver.

# Requests and routes
> Every request to a tenant route goes through the same steps. Either it ends up on one tenant's database, or it is refused before your handler runs.

## From a request to a tenant database {#path}
<figure>
<svg class="dia" viewBox="0 0 476 470" role="img" aria-labelledby="path-t path-d"><title id="path-t">The steps of a request and where it can be refused</title><desc id="path-d">One: read the tenant from the request. Without one the answer is 404. Two: look the tenant up. An unknown or inactive tenant is 404, and a failed lookup is 503. Three: is the tenant in maintenance? Then the answer is 503 with your message. Four: get a connection. When all are in use the answer is 503. Then the handler runs on the tenant's own database.</desc>
<path class="hotln" d="M136 40V430"/>
<rect class="box" x="0" y="2" width="272" height="44" rx="4"/><text x="136" y="29" text-anchor="middle" class="b">Request for acme.example.com</text>
<rect class="box" x="0" y="74" width="272" height="60" rx="4"/><text x="136" y="100" text-anchor="middle" class="b">1. Read the tenant</text><text x="136" y="120" text-anchor="middle" class="s">host, path, header, query or origin</text>
<path class="ln" d="M272 104H292"/><text x="298" y="109" class="b">404</text><text x="329" y="109" class="s">no tenant named</text>
<rect class="box" x="0" y="162" width="272" height="60" rx="4"/><text x="136" y="188" text-anchor="middle" class="b">2. Look the tenant up</text><text x="136" y="208" text-anchor="middle" class="s">in memory, then in the central database</text>
<path class="ln" d="M272 178H292"/><text x="298" y="183" class="b">404</text><text x="329" y="183" class="s">unknown or not active</text>
<path class="ln" d="M272 206H292"/><text x="298" y="211" class="b">503</text><text x="329" y="211" class="s">the lookup failed</text>
<rect class="box" x="0" y="250" width="272" height="60" rx="4"/><text x="136" y="276" text-anchor="middle" class="b">3. Is it in maintenance?</text><text x="136" y="296" text-anchor="middle" class="s">if you turned these checks on</text>
<path class="ln" d="M272 280H292"/><text x="298" y="285" class="b">503</text><text x="329" y="285" class="s">with your message</text>
<rect class="box" x="0" y="338" width="272" height="44" rx="4"/><text x="136" y="365" text-anchor="middle" class="b">4. Get a connection</text>
<path class="ln" d="M272 360H292"/><text x="298" y="365" class="b">503</text><text x="329" y="365" class="s">all of them in use</text>
<path class="hot" d="M16 410a120 13 0 0 0 240 0v42a120 13 0 0 1-240 0z"/><text x="136" y="449" text-anchor="middle" class="on b">Handler on acme's database</text>
</svg>
</figure>

While the handler runs, the default connection is the tenant's. Your models and queries need no change. When the response is ready, the connection goes back to that tenant's pool.

## When a request is refused {#refused}
{{state:refusal}}

| Answer | When | Can the client try again? |
|---|---|---|
| `404` | No tenant in the request, no tenant with that name, or a tenant that is inactive, suspended or blocked | No |
| `503` | The central database could not be read, every connection is in use, or the tenant is in maintenance | Yes. The answer says when, and is never cached |
| `500` | The host or port stored for this tenant's database cannot be used | Not until you correct it |

Every 404 has the same status, headers and body, whatever the reason. A visitor cannot find out from it which tenants exist. A request with no `Host`, or with two that differ, is a 404 as well.

## Five ways to name the tenant {#ways}
`TENANCY_PRO_RESOLVER` picks one. The usual choice is `domain`.

| Setting | Reads the tenant from | Trust |
|---|---|---|
| `domain` | The host name, looked up in the `domains` table | None needed |
| `path` | The first part of the path, as a tenant id | None needed |
| `header` | A header you name, as a tenant id | Only from a proxy you trust |
| `query` | The `tenant` parameter, as a tenant id | Only from a proxy you trust |
| `origin` | The host in the `Origin` header, looked up as a domain | Only from a proxy you trust |

A visitor can write any header, parameter or origin. The last three are therefore ignored unless the request comes directly from an address on your list of proxies. The wiring in the installation guide has an empty list, so with those three it refuses every request until you build the resolver with `resolver::build_trusted` and your proxies' addresses.

With `path` or `header`, all tenants are on one host and share one session cookie, so a browser can be signed in to one tenant at a time.

## Which route answers where {#routes}
Say for each group of routes who it is for:

| Helper | Answers on | Database |
|---|---|---|
| `tenant_only` | Tenant hosts. A central host gets 404 | The tenant's |
| `central_only` | Your central hosts. A tenant host gets 404 | Central |
| `universal_split` | Every host, with one handler for central hosts and one for tenants | The tenant's or central |
| `universal_no_data` | Every host | None. The handler must not read data |

```rust
// Inside Routing::web or Routing::api
tenant_only(router, &central, &tenancy, |r| {
    r.get("/orders", orders);
});

// Inside Routing::routes
central_only(router, &central, |r| {
    r.get("/admin", admin);
})?;
```

The two `universal` helpers want a `UniversalMarker` with a written reason, so that a route open to every host is a decision and not an accident. Never register a route that reads tenant data outside `tenant_only` or `universal_split`.

## Domains and hosts to trust {#trusted-hosts}
Outside the `local` and `testing` environments the framework answers `400 Bad Request` to a host it does not trust, before TenancyPro runs. It trusts the host of `APP_URL` and its subdomains.

| Your tenants use | Set in `with_middleware` |
|---|---|
| Subdomains of the `APP_URL` host | Nothing |
| Subdomains of another domain | `middleware.trust_hosts(["example.com", "*.example.com"])` |
| Domains of their own | `middleware.trust_hosts(["*"])`, and the two rules below |

With `["*"]` the framework no longer checks the host, so:

1. Keep the `domain` resolver. It answers 404 to a host no tenant owns.
2. Bind every central route to a central host, with `central_only` or `route.domain("admin.example.com")`. A central route without a host answers everywhere, and a link it builds, such as a password reset link, would carry whatever host the visitor sent.

Behind a proxy, let the proxy set `X-Forwarded-Host` itself. Never pass on the one a visitor sent.

## A homepage per tenant {#homepage}
{{state:homepage}}

`site_routes` adds `/` for tenants. It reads a small text file from the tenant's own files:

```text site/profile.txt
title: Acme Anvils
primary: #ff0000
background: #ffffff
logo: brand/logo.png
section: Opening hours | Monday to Friday, 9 to 17
```

The first three lines are required and `section` can repeat. A missing or invalid file is a 404. Register these routes with `Routing::routes`. Tenants whose files are on S3 have no homepage yet.

## How long a tenant is remembered {#cache}
Each running server keeps a tenant it found for `TENANCY_PRO_CACHE_TTL` seconds, 300 unless you change it, and a host that nobody owns for `TENANCY_PRO_NEGATIVE_CACHE_TTL`, 60 seconds. So a tenant you suspend from the console can be served for up to five more minutes. To make it immediate, call `registry().invalidate_tenant` in your application, or set a lower time. Tenants found by id, with `path`, `header` or `query`, are not kept.
