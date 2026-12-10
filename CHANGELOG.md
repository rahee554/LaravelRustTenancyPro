# Changelog

All notable changes are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- Tenant domain normalization and an exact central-domain check.
- Tenant identity, status and `Secret` redaction.
- Tenant registry with a bounded, time-limited cache and explicit invalidation.
- Central schema as framework migrations (tenants, domains, module tables).
- Module assignments and route visibility.
- Per-tenant connection routing with a bounded pool budget.
- `tenant:migrate` and `tenancy:check` commands (first slice, against a supplied backend).
- Module seeders with a first-enable hook.
- Per-tenant API route groups, sessions, storage and broadcasting channels.
- Isolation design recorded as ADR-0004.
- Project logo, banner, README, installation, usage, AI and contribution guides.

### Known gaps
- Live MySQL integration tests need Docker Desktop to be running.
- Tenant queues, cache keys and mail are in review.
- Per-tenant log isolation is an open owner question (ADR-0004 currently tags logs).
