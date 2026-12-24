---
type: Reference
title: "ESDiag API-collects only Elasticsearch/Kibana/Logstash; everything else is product-provided"
status: accepted
tags: [repository, adr]
---

# ESDiag API-collects only Elasticsearch/Kibana/Logstash; everything else is product-provided

`Collect` (pulling live APIs) is scoped to **Elasticsearch, Kibana, and Logstash**.
Elastic Agent and all platform diagnostics are **product-provided**: the product or
platform generates its own bundle, and ESDiag consumes it via `Load` — it never
API-collects them. This defines what the `Collect` stage actually applies to, and
distinguishes deliberate scope boundaries from unfinished work.

## Acquisition by product

- **API-collectable** (ESDiag pulls live APIs, per the collection definition):
  Elasticsearch, Kibana, Logstash.
- **Agent** — Elastic Agent produces its *own* diagnostic bundle. ESDiag `Load`s it;
  API collection is **out of scope by design**. Processing is in progress (PR293).
- **Platform** (ECE, ECK, KubernetesPlatform) — the platform generates its own
  diagnostic. ESDiag `Load`s the platform bundle (and processes ECK/K8P; ECE carries
  no application data). Platform-level API collection is **out of scope**.

## Two kinds of gap (distinct, not interchangeable)

- **Out-of-scope by design:** Agent API collection; platform-level API collection.
- **Not yet implemented (in progress):** Kibana processing (on a branch); Agent
  processing (PR293).

Both surface today as a skip/unsupported error, but they mean opposite things — see
the `Skipped` refinement in ADR-0016.

Note that **Agent appears on both lists**, for different stages: collecting Agent over
its APIs is the by-design boundary, while processing an Agent bundle ESDiag has Loaded
is unfinished work. Conflating the two is the easy mistake, and reporting the second as
the first tells a user that the feature they are waiting on is never coming. The
classification hangs on the error message a stage raises, so a recognized application
without a processor must carry its own, never the shared unsupported-bundle message.

## Consequences

- **The `Collect` stage applies only to Elasticsearch/Kibana/Logstash.** Agent and
  platform diagnostics enter the pipeline via `Load`, so a job over them is
  `Load → [Process] → …`, never `Collect`.
- **A possible future "trigger generation then Load"** — ESDiag could *initiate* an
  ECE/ECK/Agent bundle generation and then `Load` the result. That is a delegated
  acquisition flow distinct from API `Collect` (the product collects itself); noted as
  a potential capability, not current scope.
- The collection definition / registry (ADR-0005) only ever describes API sources for
  the three API-collectable products.

## Amendment (2026-12-23): ECE Admin API v1 is API-collectable via `Collect`

Elastic Cloud Enterprise (ECE) exposes a read-only Admin API v1 (`/api/v1/platform`,
`/api/v1/platform/infrastructure/allocators`,
`/api/v1/platform/infrastructure/runners`, `/api/v1/deployments`, and
`/api/v1/platform/configuration/instances`) that does not require an in-cluster
collector binary or Kubernetes API access. Requiring operators to script manual `curl`
snapshots before `Load` creates friction and risks leaking allocator `settings` or
credentials into ad-hoc bundles.

**Decision:** Reclassify **ECE platform diagnostics only** as API-collectable via
`Collect` (while remaining loadable via `Load` when supplied as an existing snapshot).
**ECK (`Platform::ECK`), KubernetesPlatform (`Platform::KubernetesPlatform`), and
Elastic Agent (`Application::Agent`) remain `Load`-only by design.**

### Consequences

- **`Collect` now applies to four live API targets:** Elasticsearch, Kibana, Logstash,
  and ECE Admin API v1 (`Application::Ece`, `Receiver::Ece`, `Collector::Ece`).
- **Collection registry (ADR-0005):** `assets/ece/sources.yml` defines the five ECE
  Admin API v1 endpoints and their bundle output paths, including
  `platform/configuration/instances.json`.
- **Diagnostic classification (ADR-0001) is unchanged:** `Collector::Ece` writes a
  bundle with `manifest.json` (`runner: "ece"`, `product: "ece"`,
  `diagType: "ece-diagnostics"`) that round-trips directly into `Process` as
  `platform: elastic-cloud-enterprise` with `application: None`, indexing into
  `metrics-ece.*-esdiag`.
- **Credential and secret hygiene:** `EceReceiver` marks `Authorization` headers
  sensitive and redacts URL userinfo from logs/display output; `Collector::Ece` strips
  `settings`, `external_links`, and secret/credential/token fields from JSON responses
  before writing the bundle.
- **Scope boundary preserved for Kubernetes and Agent:** ECK, KubernetesPlatform, and
  Elastic Agent continue to reject live `Collect` as out of scope by design and enter
  only via `Load`.
