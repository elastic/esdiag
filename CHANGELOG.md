# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Historical entries before this file existed were reconstructed from the
published release notes, maintenance branches, and tagged history.

## [Unreleased]

### Added

- Added a public ESDiag overview page at https://elastic.github.io/esdiag/.
- Added a native Elasticsearch logs exporter (`ESDIAG_LOGS_URL`, `ESDIAG_LOGS_APIKEY`, `ESDIAG_LOGS_USERNAME`, `ESDIAG_LOGS_PASSWORD`, `ESDIAG_LOGS_INSECURE`, `ESDIAG_LOGS_HOST`, `ESDIAG_LOGS_DATA_STREAM`, and `esdiag.yml` `logs.host`) that ships structured tracing logs asynchronously via `_bulk` `create` to `logs-esdiag-default` (#475).
- Added opt-in daily-rotating file logging (`ESDIAG_LOGS_PATH`, `ESDIAG_LOGS_RETENTION_DAYS`, and `esdiag.yml` `logs.path` / `logs.retention_days`) writing `esdiag-YYYY-MM-DD.log` files with 30-day default retention and gzip compression of prior days' logs on rollover in `serve` mode and on exit for one-shot commands (#475).
- Added `esdiag mcp`, a local stdio MCP server that offers host, output, keystore status, collect, process, send, job, Agent Builder, and setup commands as tools with structured results, progress notifications, and safety annotations, and registered it in the Claude Code and Codex plugins (#307).
- Added `esdiag setup completions <shell>` to install bash, zsh, fish, and PowerShell completion scripts for the running binary, or print them with `--print`.
- Added `esdiag setup env [--env-file <path>]` to install assets into the deployment that `ESDIAG_OUTPUT_*`, `ESDIAG_KIBANA_URL`, and `ESDIAG_KIBANA_SPACE` declare, and `esdiag setup context [name]` to install assets into the services an Elastic CLI `.elasticrc` context defines. Both set up whichever of Elasticsearch and Kibana the source declares (#431).
- Added `--activate-trial` and `ESDIAG_SETUP_ACTIVATE_TRIAL` to start a 30-day Elasticsearch trial license during setup, a trial checkbox to the web onboarding output setup, and `--activate-trial=true|false` to `esdiag local` and `esdiag-local` (#431).
- Added an experimental `elastic diag` profile with context-backed collection, named output contexts, saved symbolic context references, and explicit Cloud-admin deployment targets (#339).
- Added `esdiag-lite.sh` and `esdiag-lite.ps1`, each with a SHA-256 checksum, to every GitHub release.
- Added pull-request checks for the ESDiag Lite scripts, including the Windows PowerShell tests.
- Added processing for ECK diagnostic bundles, indexing operator settings and logs, ECK resources and nodeSets, and Kubernetes node, pod, container, volume, and event state alongside the included Elasticsearch diagnostics (#73).
- Added the ECK Platform Overview dashboard, linked from processed ECK bundles in place of the Cluster Report (#73).
- Added `esdiag collect` support for Elastic Cloud Enterprise (ECE) Admin API v1 hosts (`--app ece`, Basic and API key authentication, `--accept-invalid-certs`), writing a sanitized `ece-api-diagnostics-*.zip` bundle with `manifest.json` (`runner: "ece"`) that strips `settings`, `external_links`, and secret/credential fields and round-trips directly into `esdiag process` (#117).
- Added processing for ECE Admin API v1 platform diagnostic snapshots into `metrics-ece.*-esdiag` data streams covering consolidated allocator hardware, memory consumption, estimated committed storage quota (`storage.quota_committed_mb`, `storage_quota_committed_pct`, `storage.estimated: true`, which can exceed 100% when disk quotas are overcommitted relative to physical disk), memory-quota-share CPU estimates across collection dates, zone/platform memory pressure and imbalance, instance placement, runner inventory, and configurable memory-only over/under-utilization flags (`ESDIAG_ECE_MEMORY_OVER_PCT`, `ESDIAG_ECE_MEMORY_UNDER_PCT`) (#117).
- Added the ECE Hardware Overview, ECE Consumption Trend, ECE Memory Pressure, and ECE Over-Under Utilisation Kibana dashboards and data views, with a `diagnostic.id` control on every ECE dashboard, a saved time range, and an ECE Hardware Overview drilldown from the Diagnostic List that pins the selected diagnostic (#117).
- Added receiver-stage normalization for malformed IPv4 values in scrubbed diagnostics, with `--scrubbed` CLI flag and upload checkboxes on the main, Advanced, and Job Builder pages.
- Added processing for Kibana diagnostic bundles, including status, settings, security, Fleet, alerting, spaces, monitoring, synthetics, and detection-engine data.
- Added Kibana Host Health and Kibana Task Manager dashboards for processed Kibana diagnostics.
- Added one document per Kibana Task Manager task type in `metrics-kibana.task_manager.task_type-esdiag`.
- Added processing of `syscalls/sar.txt` in Elasticsearch bundles into the host-scoped `metrics-host.sar-esdiag` stream, covering every SAR section with per-CPU, device, interface, and filesystem documents, correlated to the Elasticsearch nodes on the host, including co-located ECE and ECK nodes.
- Added `syscalls.<key>` processing options for host command output. `standard` and `support` diagnostics process `syscalls/sar.txt` when present; an explicitly requested but missing or unparseable file is reported as a warning.
- Added the Host Activity Compute, Storage, Network, and System dashboards, modeled on kSar, and their data view. Each opens with the Elasticsearch links beside a shared Hosts Overviews links panel that connects them, and Hosts Overview shows the Hosts Overviews links in place of the Nodes links.
- Added `sar.io.device_class`, which classifies block devices the same way whether `sar` names them by kernel name or by device number.

### Changed

- **Breaking:** File logging is now disabled by default instead of unconditionally writing `~/.esdiag/last_run/esdiag.log`. Set `ESDIAG_LOGS_PATH` or `logs.path` in `~/.esdiag/esdiag.yml` to enable daily file logging (#475).
- **Breaking:** `esdiag setup` now requires a subcommand (#431):
  - `esdiag setup <output>` becomes `esdiag setup output <output>`, which installs Elasticsearch assets and the assets of the output's linked Kibana viewer.
  - `esdiag setup <elasticsearch-host>` and `esdiag setup <kibana-host>` become `esdiag setup elasticsearch <host>` and `esdiag setup kibana <host>`. Each installs only that service's assets and rejects a saved host of the other app.
  - A saved host named `elasticsearch` or `kibana` no longer works the old way: `esdiag setup kibana` now targets the default output's Kibana viewer, not the host named `kibana`. Repeat the name, as in `esdiag setup kibana kibana`.
  - `esdiag setup` without a host becomes `esdiag setup env` for `ESDIAG_OUTPUT_*` deployments, or `esdiag setup output` for the saved default output. `setup output`, `setup elasticsearch`, and `setup kibana` no longer read `ESDIAG_OUTPUT_*`.
  - `esdiag agent skills --target <agent>` becomes `esdiag setup skills [agent]...`.
- **Breaking:** Setup no longer starts a trial license on its own. `esdiag setup`, `esdiag init` for an existing output, and web onboarding leave an unlicensed cluster's license alone unless you opt in; without the opt-in they install the Elasticsearch assets, skip the Kibana Agent Builder assets, and report a `partial` outcome. `esdiag init` asks before starting a trial. A new `esdiag local` stack still starts a trial on its first setup (#431).
- **Breaking:** ESDiag's Kibana assets now require Elasticsearch and Kibana 9.5 or later. The bundled saved searches use the Kibana 9.5 format, which Kibana 9.4 cannot import.
- Setup failures without an HTTP response now report the `setup_failed` outcome category.
- CLI commands that need a saved secret from a locked keystore, such as `esdiag collect`, now prompt for the keystore password on an interactive terminal and continue instead of failing. Non-interactive runs still fail.
- A command that cannot read a saved secret because the keystore is locked now always reports the `keystore_failed` category, including saved jobs and setup commands, with a message to run `esdiag keystore unlock` or set `ESDIAG_KEYSTORE_PASSWORD`. A job that fails this way after saving or sending its archive still reports its completed stages and that a retry is not safe.
- Updated workspace dependency requirements and the lockfile for the 0.18 development cycle, and regenerated third-party notices.
- Split the library into the `esdiag-core` and `esdiag-gui` crates, published to crates.io alongside `esdiag` at the same version. They have no supported public API; `cargo install esdiag` is unchanged. Log lines now name `esdiag_core` or `esdiag_gui` modules instead of `esdiag`.
- Log lines from `collect`, `process`, `send`, `output`, `host`, `job`, `keystore`, `agent ask`, and `setup` now name `esdiag_core::operations` modules instead of `esdiag`. When `esdiag host remove` deletes the host but cannot update settings, it now reports a `WARN` log line instead of printing `Warning:` to stderr.
- Standardized raw-bundle transfer terminology on `send`, including `esdiag send` and `collect --send`; `upload` now refers only to the Elastic Upload Service.
- Kept concurrent upload status streams independent so starting another upload does not stop updates for an earlier one.
- Enabled raw-response reads for file archives, in-memory archives, and directories through the shared receiver API.
- Normalized malformed IPv4 octets larger than machine integer limits without numeric overflow.
- Buffered scrub normalization output to avoid per-byte temporary-file writes.
- Changed uploads to reject malformed multipart data and discard staged files rather than silently selecting a scrub override.
- Limited node-name fallback enrichment to unambiguous matches, preserving exact node-ID precedence.
- Preserved HTTP-client identifiers unchanged during scrub normalization.
- Rejected unterminated JSON strings during scrubbed diagnostic reads instead of silently supplying a missing closing quote.
- Improved diagnostic archive processing performance and memory efficiency by opening independent ZIP handles per read, using `from_slice` with a 256 MB cap for non-streaming JSON entries, framing streaming JSON entries into a reusable buffer, switching deflate decompression to `zlib-rs`, pre-serializing exporter batches outside writer locks, caching flattened Elasticsearch metadata values, and eliminating `serde` `Content` buffering and rayon spin-contention on hot paths (#324).
- Moved the Hosts dashboard link from the Nodes overview links to the end of the Elasticsearch overview links, after Search.

### Fixed

- Fixed calculation of small and large shard size counts on Shards Size Overview by using `shard.store.total_data_set_size_in_bytes` instead of `shard.store.size_in_bytes` (#487).
- Fixed `shard.indexing.avg_docs_sec` reporting `0` after shard relocations or node restarts by calculating it from the persistent `shard.docs.count` instead of the in-memory `shard.indexing.index_total` counter.
- Fixed alias-based write indices emitting `index.is_write_index: false` on `metrics-shard-esdiag` documents, aligning shard documents with `metrics-index-esdiag` so write-index doc-rate aggregations include alias rollovers.
- Fixed the Elasticsearch exporter dropping documents that the output cluster throttled per item. When a bulk response is HTTP 200 with items rejected with status `429`, only those documents are sent again with the `ESDIAG_EXPORT_RETRY_*` backoff, and they count as errors only once the retries are exhausted (#463).
- Fixed `esdiag setup` repeating provenance field warnings for every older data stream backing index on each run. It now warns per index only for indices that can still receive writes, summarizes older backing indices with unlinked provenance fields in one line per data stream, and only asks for a rollover after adding an alias to a writable index.
- Fixed `.elasticrc.yml` errors exposing secrets. A malformed `$(...)` expression no longer echoes the field's value, and invalid service URL errors show the configured URL with its userinfo redacted instead of the resolved URL.
- Preserved the legacy `settings.json` bundle filename while keeping `IndicesSettings` as the explicit code and dispatch name.
- Fixed ECK (`eck-diagnostics`) and Kubernetes Platform bundles failing with "Failed to parse version.json" because they were processed as Elasticsearch diagnostics. They are processed as platform bundles again, and their included Elasticsearch diagnostics are processed as children.
- Fixed `esdiag setup` failing on Elasticsearch Serverless Kibana projects with "Failed to search Kibana space 'default' for ESDiag assets (400 Bad Request)". The check that keeps ESDiag assets in one Kibana space now works on Serverless.
- Fixed Kibana 9 collection failing for internal APIs, connectors, alerting rules, Fleet and security packages, and agent upgrade status, and stopped reporting missing endpoint exception lists as collection failures.
- Fixed `esdiag host add` and `esdiag host update` asking for the keystore password twice when a host uses a keystore secret and the keystore is locked. They now ask once.
- Fixed commands that read saved hosts while another command saves them seeing an empty or partial `hosts.yml`. The file is now replaced atomically, and on Unix it is readable only by its owner.
- Fixed Windows saves of `hosts.yml` and the keystore briefly removing the file, so a command reading it at the same time could find no saved hosts or no keystore.
- Fixed absolute Windows paths with a drive letter, such as `C:\diagnostics`, being rejected as URLs or as saved-host template references. They are now read as local files and directories, including as a saved job's local output directory.

### Security

- Saved host results from `esdiag host list`, `host add`, `host update`, and the web host list no longer show credentials embedded in a host's URL or URL template.
- Limited upload scrub-checkbox metadata to 64 bytes and rejected oversized or unreadable (invalid UTF-8) values without retaining staged files.
- Escaped uploaded filenames in HTML responses to prevent markup and script injection.
- Limited scrub normalization to 128 nested JSON objects or arrays, rejecting deeper input before further traversal-context allocation; raw syntax validation retains its stricter `Value` recursion limit, and disabled normalization and excluded files retain existing consumer limits.
- Updated `zip` to `9.9.0` and `cookie` to `0.18.3` to remediate Dependabot security advisories (CVE-2026-115905, CVE-2026-115906, CVE-2026-115907, CVE-2026-115908, CVE-2026-115909, CVE-2026-140014).

## [0.17.0] - 2026-10-13

### Added

- Added configurable identity headers for shared service authentication.
- Added role- and deployment-based onboarding guides for collection and sharing, processing and analysis, local and remote diagnostic clusters, Agent Skills, and shared services.
- Added interactive `esdiag init` onboarding for securely configuring a local diagnostic user, output deployment, collect hosts, and default saved job (#377).
- Added `esdiag agent ask` for finite Kibana Agent Builder questions with explicit conversation follow-ups and Kibana recovery links (#379).
- Added `esdiag process --ask` to start an Agent Builder conversation about a newly processed diagnostic with its identifier included automatically (#379).
- Added `esdiag agent skills` to install the running binary's offline, version-matched ESDiag skill for Claude Code, Codex, and OpenCode (#379).
- Added `esdiag local` to provision and manage a local Elastic Stack through a Rust-owned lifecycle, with core as the default and an explicit full-container override.
- Added resumable user-mode web onboarding at `/welcome`, including masked keystore and API-key forms for configuring a diagnostic workflow.
- Added optional Elastic Upload Service forwarding to `esdiag-lite.sh` for newly collected and existing ZIP archives.
- Added `esdiag-lite.ps1` for version-aware Elasticsearch diagnostic collection on Windows PowerShell.
- Added the Index Detail dashboard showing the full vertical slice of metrics (operations, documents, storage, settings, shard distribution, data stream/alias membership, and shard workload balance) for a single selected index.
- Added the Node Detail dashboard, scoped by the incoming `diagnostic.id` and `node.name` drilldown filters, breaking a single node down by its own sub-dimensions: operation volume and cost, thread pool queueing and rejections, circuit breaker headroom, JVM memory pools, cache effectiveness, indexing pressure by stage, filesystem and allocation, and the indices holding shards on that node.
- Added the Ingest Pipeline Detail dashboard, scoped by the incoming `diagnostic.id` and `ingest.pipeline.name` drilldown filters, breaking a single pipeline down by processor, processor type, and executing node, with per-processor execution order, cost, and failure rate. Surfaces processor failures separately from pipeline failures, so errors absorbed by `on_failure` or `ignore_failure` stay visible.
- Added drilldowns to the Index Detail, Data Stream Detail, and Alias Detail dashboards from the bulk and indexing rate charts on Daily Indexing Overview, the per-node operation charts on Index Operations Overview and Datastream Operations Overview, the per-node shard CPU time charts on Ingest Nodes Overview and Search Nodes Overview, and the rollover alias and newest indices panels on Index Settings Overview.
- Added drilldowns to the Node Detail dashboard from every per-node chart and thread pool table on Ingest Nodes Overview and Search Nodes Overview.
- Added a native Windows x86_64 release archive, `esdiag-VERSION-x86_64-pc-windows-msvc.zip`, that runs without the Visual C++ Redistributable.

### Changed

- Changed native Windows local-stack lifecycle commands to identify the managed web service by executable and creation time, report its running status, and stop it during restart and shutdown.

- Increased the native Windows CLI main-thread stack reserve to 8 MiB so local asset installation can run without exhausting the default stack.

- Changed native Windows local-stack state and run logs to resolve from `USERPROFILE` without requiring `HOME`; run-log cleanup now honors `ESDIAG_HOME`.
- Documented the Windows container paths as WSL on WSL and Hyper-V on PowerShell, including the 8 GiB memory minimum and fixed Hyper-V memory configuration.

- Changed PowerShell Lite uploads to retain the upload ID in request URLs.
- Changed PowerShell Lite watch jobs to forward collection arguments, preserve the invoking directory, and report failed collections with a nonzero exit code.
- Changed browser opening and clipboard copying under WSL to use the Windows desktop, including Unicode clipboard text.
- Changed browser launch failures to try available alternatives and report unsuccessful exit statuses. A launcher that keeps running, such as `xdg-open`, counts as opened instead of blocking until the browser closes.
- Changed web onboarding to return each next step directly to the submitting browser, so setup advances when a diagnostic user is configured.
- Changed `esdiag init` to ask for the diagnostic user before offering web setup, so the web interface starts with that user. After a terminal setup that started a local stack, init now asks before opening the web interface, defaulting to no.
- Changed new keystore password prompts to ask again when the password is empty or the confirmation doesn't match, instead of exiting.
- Updated the local Elastic Stack default to version 9.5.5 for new `esdiag local` and `esdiag-local` stacks. Existing stacks upgrade with `esdiag local upgrade` or `esdiag-local upgrade`.
- Replaced `esdiag-local up --upgrade` with an `upgrade` command for `esdiag local` and `esdiag-local`. It asks for `[y/N]` confirmation or accepts `--force`, restarts a running stack on the new images, and leaves a stopped stack stopped. `up` now warns about an older stack and starts its recorded versions instead of failing, and `esdiag-local up` rejects version overrides that differ from an existing stack.
- Changed `esdiag serve` to bind to `127.0.0.1` by default. Set `--bind` or the new `ESDIAG_BIND` variable to listen elsewhere; the container image sets `ESDIAG_BIND=0.0.0.0`.
- Changed `esdiag host add` to reference a keystore secret with the host's name when `--secret` and inline credentials are omitted, matching URL-template hosts.
- Changed CLI commands to write their full log to `~/.esdiag/last_run/esdiag.log` and show only warnings and errors in the terminal unless `--debug` or `LOG_LEVEL` is set. `esdiag serve` still logs to stderr.
- Changed `esdiag local` lifecycle commands and `esdiag init` to show short progress messages, with container runtime output sent to the run log. Podman's external compose provider banner is suppressed.
- Changed `esdiag init` prompt defaults to follow earlier answers: local storage is the default when a container runtime is available, starting a local stack defaults to yes after choosing local storage, and adding the collect role to an existing host at the same URL defaults to yes.
- Changed `esdiag init` to suggest the diagnostic user from `$EMAIL`, then `git config user.email`, then `whoami`.
- Changed `esdiag local up`, `esdiag local open`, `esdiag init`, and `esdiag-local` to ask before copying the Kibana `elastic` password to the clipboard, and not to copy it without an interactive terminal unless `--copy-password=true` is passed.
- Changed the diagnostic selector
 and diagnostic counts in the Elasticsearch Indexing Hotspots - Nodes, Index Workload Balance, and Search Summary dashboards to use `diagnostic.id` instead of `diagnostic.uuid`, so captures are identified by cluster name and collection date rather than an opaque UUID.
- Made source-tree notice generation opt-in so Cargo package verification and registry installation use committed notices.
- Limited web onboarding to builds with both keystore and setup support, preserving host and keystore management in builds without setup.
- Restored the published Elasticsearch client dependency with a response compatibility adapter so ESDiag can be packaged from registry dependencies.
- Updated semver-compatible Rust crate dependencies and regenerated third-party notices for the release.
- Changed the container image to build and run against OpenSSL 3, so Linux release binaries run on hosts without OpenSSL 4.
- Changed repository text files to check out with LF line endings on every platform, so Windows builds embed the same assets as other platforms.

- Changed `elasticrc` to parse schema-keyed `ServiceConfig<T>` values that resolve into typed runtime `Service<T>` values.

- Enabled failure stores for new diagnostic data streams so rejected documents can be inspected and recovered.

- Changed local startup to retry transient Elasticsearch authentication failures while security initializes.
- Changed the managed native server to use local output credentials and report early exits with a log path.
- Changed onboarding to return to output selection when replacement is declined.
- Changed API key source menus to use consecutive numbering when local credentials are unavailable.
- Changed endpoint validation to distinguish network failures using the underlying error chain.
- Changed duplicate keystore-secret failures to report the `conflict` outcome category.
- Changed onboarding to show workflow changes when resuming and changing a saved workflow.
- Changed onboarding to offer only available credential sources.
- Changed onboarding to prompt for a diagnostic user without defaulting to the shell username.
- Changed keystore replacement errors to suggest the `update` command.
- Changed `esdiag local --help` to list the local-stack commands.
- Changed Kibana asset setup to honor `ESDIAG_KIBANA_SPACE`, with `_default` selecting the default space and unprefixed API and dashboard URLs.
- Changed diagnostic platform fields to serialize stable hyphenated platform keys (#347).
- Changed platform detection to identify Elastic Cloud Hosted bundles from a cluster license issued to `Elastic Cloud`, so API-only hosted bundles no longer report an unknown platform (#347).
- Changed collection and processing source selection to use canonical registry keys and added a maintainer reconciliation utility for upstream support-diagnostics sources (#348).
- Kept manifests and indexed diagnostics compatible across the platform/application split (#354).
- Changed diagnostic outcome derivation so optional sources absent from imported bundles do not make otherwise successful processing partial (#350).
- Changed `process` to return a non-zero exit when the derived diagnostic outcome is failed (#350).
- Changed synchronous API results to include a derived `outcome` field and align failed statuses with failed report outcomes (#350).
- Changed service-mode web authentication, event delivery, and job admission to use a pluggable auth provider, owner-scoped UI events, and service job caps (#351).
- Changed saved jobs to rewrite legacy `jobs.yml` definitions into the versioned phase-based schema on first read (#353).
- Scoped live `Collect` to Elasticsearch, Kibana, and Logstash; Agent and platform diagnostics now direct users to `Load`/`read` product-provided bundles (#355).
- Changed CLI, web, and synchronous API diagnostics to use one staged execution workflow, including independent processed-document export and raw-bundle upload targets.
- Changed Agent Builder commands and `process --ask` to require the Cargo `agent` feature; the default build continues to include them (#379).
- Replaced `min-diag.sh` with the collection-only, version-aware `esdiag-lite.sh`, using environment-based Elasticsearch authentication, optional ZIP output, and no `jq` runtime dependency.
- Changed Agent Builder progress updates to identify the selected agent by name instead of the generic `Agent Builder` label (#379).
- Changed saved hosts to distinguish target applications from Cloud routing and unresolved URL templates, with clearer validation for legacy host records (#366).
- Changed finite CLI commands to emit typed YAML outcomes on stdout by default, with `--format json` available for interoperability; command failures now return safe structured results and document streams retain their NDJSON-only stdout contract.
- Changed the portable Agent Skill to compose native ESDiag commands and output-deployment configuration, replacing external helper scripts and analysis-specific environment variables (#379).
- Changed omitted CLI output and diagnostic-user resolution to use saved non-secret application preferences after explicit command and environment configuration (#377).
- Changed `esdiag init` to configure only the collection, processing, and asset-installation stages selected by the user.
- Changed `esdiag init` to offer a binary-owned core local stack when local
  processing has no existing deployment.
- Changed `esdiag init` to defer opening a newly created local-stack web UI until every onboarding stage completes.
- Changed `esdiag local up` to open the web onboarding page instead of the web UI root.
- Changed the Advanced page to open on the New collection tab, with Existing available as the second tab.
- Changed local-stack onboarding to show a spinner while Elasticsearch and Kibana start, then clear the status when both are running.
- Changed terminal onboarding to select collection-only, existing processing, or both in one three-option prompt.
- Changed web onboarding to let users add a diagnostic source later without blocking access to ESDiag.
- Changed web onboarding to validate new host credentials before saving their keystore references and safely display quoted errors.
- Changed user-mode onboarding startup to report an unconfigured output accurately and suppress expected missing-output warnings.
- Changed the web interface to use stable Datastar 1.0.3 instead of a release candidate.
- Changed the global web event stream to close while a page is hidden, preventing stale connections from delaying navigation.
- Moved repository maintenance utilities to an unpublished workspace crate so Cargo installation includes only the `esdiag` executable.
- Changed web onboarding to report Elasticsearch and Kibana asset status separately and provide install or reinstall actions.
- Changed the Remote cluster configuration step to show unknown asset status until a remote deployment is saved.
- Changed local-stack onboarding to report the detected container runtime separately from its stack-management method.
- Changed web onboarding to recognize environment-provided diagnostic clusters, validate their authenticated Elasticsearch and Kibana endpoints, and report whether required ESDiag assets are installed.
- Changed user-mode web output selection to persist shared `esdiag.yml` preferences, with a backup-backed migration for representable legacy `settings.yml` targets.
- Changed `esdiag-local` to retain `auto`, `core`, or `full` stack mode per
  deployment. Core mode uses the matching native binary and avoids an ESDiag
  container; full mode preserves the containerized runtime.
- Changed the scalar `thread_pool.estimated_time_interval` and `xpack.searchable.snapshot.shared_cache.size` values to map to `.current` fields, so they no longer conflict with the nested `warn_threshold` and `max_headroom` settings, which keep their original paths.
- Changed `esdiag setup` to roll over existing ESDiag data streams when a bundled index or component template has a higher `version` than the installed one, logging each rollover, so corrected mappings apply to new writes without a manual rollover. Every bundled template now has a `version`, bumped by hand only when a rollover is needed. Setup keeps an installed template whose version is newer than the bundled one, so an older ESDiag release cannot downgrade it.

- Changed `esdiag serve` in user mode to use the `user` saved in `~/.esdiag/esdiag.yml` instead of `Anonymous`. A configured user, from `ESDIAG_USER` or `esdiag.yml`, now sets the job owner and locks the User field, including on `/welcome`. If `esdiag.yml` can't be read, the server returns a configuration error (HTTP 500) instead of `Anonymous`, including the settings modal and settings save when `ESDIAG_USER` is set.
- Changed web output settings to report an unreadable `esdiag.yml` instead of replacing it with defaults.
- Changed the full-mode `esdiag local` web container to run as the host's configured user instead of `Anonymous`. `esdiag local up` and `esdiag local restart esdiag` pass that user to the container.

### Fixed

- Fixed setup duplicating Kibana assets across spaces. When ESDiag assets already exist in another Kibana space, setup now stops before importing anything and names that space.
- Report write failures now fail the command, even when Elasticsearch returns HTTP 201 after failure-store capture. CLI errors keep completed document counts, and local reports include the error.
- Kept thread-pool warning thresholds and searchable-snapshot cache headroom settings instead of dropping them.
- Added a searchable mapping for the cluster flood-stage maximum headroom setting.
- Added failure-store read access to the bundled diagnostic user role. The role still cannot change failure-store options or retention.
- Fixed setup skipping the bundled diagnostic user role on Serverless. Setup now installs it and, when the credentials cannot manage roles, logs a warning instead of failing.
- Fixed `esdiag init` asking to replace the default job it had just created when setting up both collection and processing.
- Fixed `esdiag init` failing when you declined to replace an existing default or saved job. It now keeps a job that fits the selected workflow and completes; for a job that doesn't fit, it asks before replacing it and explains how to recover if you keep it.
- Fixed repeated `esdiag setup` runs failing when a bundled Kibana workflow already exists.
- Fixed incomplete Kibana setup summaries omitting assets installed before a later failure.
- Fixed HTTP 409 failures reporting the `invalid_input` category instead of `conflict`.
- Fixed unresolved saved hosts displaying the wrong application while editing.
- Avoided buffering an extra copy of each JSON source when processing diagnostic directories and archives.

- Fixed the Lifecycle Overview dashboard resetting the global time filter to the default 15-minute window on cold load, which hid diagnostic data; it now stores a 90-day range so lifecycle data is visible by default (#365).

- Ported the released web statistics and active serve-output fixes to the unified job runner, counting created documents from completed reports (#380, #381).

- Kept browser upload processing connected while its card is replaced, allowing completion links and statistics to arrive.
- Created the runtime report directory when saving diagnostics from a fresh service environment.
- Mapped optional diagnostic case numbers so Diagnostic List controls work before any case number is ingested.
- Removed an empty Search Summary visualization that rendered an error instead of content.

- Explicitly mapped the HTTP maximum warning-header size setting, preventing node-settings rejection without changing shared dynamic-template suppression rules.
- Fixed successful Logstash diagnostics reporting partial outcomes because parsed sources were not recorded as parsed.
- Resolved imported Kibana dashboard and data-view IDs before generating diagnostic links, including imports that assign new IDs in another space.
- Fixed duplicate upload result cards by replacing the existing upload card when processing starts.
- Fixed dashboard navigation panels rejected by current Kibana by removing obsolete saved-object IDs and duplicate references.
- Fixed node HTTP and transport settings indexing when both `type` and `type.default` are present, preserving both values.
- Included bulk rejection reason samples in diagnostic report warnings and hosted result cards.

- Fixed Serverless setup rejecting the diagnostic report lifecycle by requesting 3650-day retention with lifecycle enabled.
- Fixed Elasticsearch asset rejections preventing the combined setup command from installing Kibana assets.
- Fixed indexing failures naming the submitted stream instead of the destination returned after ingest rerouting.
- Fixed cluster settings with both `rest.incremental_bulk` and its sub-settings being rejected during indexing.
- Fixed unpaired output hosts linking to an unrelated environment Kibana viewer.
- Fixed documents redirected to a failure store being counted as successfully indexed diagnostic documents.

- Fixed first-run output validation trying to read a pasted API key from the keystore before it had been saved.
- Fixed onboarding accepting invalid confirmations and aborting on invalid URLs or default-job host selections; output validation now identifies endpoint failures and offers a retry.
- Fixed local-stack startup failures deleting the files needed to retrieve credentials, retry startup, or stop running containers.
- Fixed local-stack readiness checks panicking inside the async runtime and rejecting reachable ESDiag services that require authentication.
- Fixed processing results omitting rejected-document counts and affected indices.
- Fixed setup results reporting incomplete mapping updates without a partial outcome and recovery guidance.

- Fixed legacy diagnostic writers being rejected after rollover by keeping both provenance field names writable and searchable; setup now warns about incompatible existing mappings.
- Fixed Serverless setup failures caused by security and license probes (#390).
- Fixed Serverless asset installation failures caused by unsupported ILM template settings, Kibana space controls, and read-only fields in default-agent updates (#390).
- Fixed searchable-snapshot documents being rejected by Elasticsearch by placing their stats mappings under `searchable_snapshot`.
- Fixed `esdiag local` launcher execution and structured outcomes for help output and forwarded state directories (#382).
- Fixed compilation of every `server`, `setup`, and `keystore` feature combination, including `--no-default-features` (#347).
- Fixed the file, stream, and directory exporters reporting a fabricated HTTP `200` request status; they now report the reserved `0` that means "no HTTP transport", so a real Elasticsearch response is distinguishable from a local write (#350).
- Fixed legacy `jobs.yml` migration failing the whole file when one saved job selected a source the current registry no longer knows; such a selection now migrates as authored and is reported when that job runs (#353).
- Fixed `diagnostic.application` and `diagnostic.platform` matching nothing in indices created before those fields were renamed; `setup` now installs the mirrored field alias on them, so a dashboard resolves either provenance name across old and new indices (#354).
- Fixed four ESDiag data views matching on a bare `{class}-{subtype}` prefix, which also matched indices ESDiag does not own; they now pin the `-esdiag` stream suffix (#354).
- Fixed a loaded Elastic Agent diagnostic reporting as skipped by design, which read as "ESDiag will never process this"; it now reports as not yet implemented (#355).

### Security

- Disabled direct Elasticsearch API key inputs in shared service mode.
- Removed server-owned authentication state from browser Datastar signals.
- Clarified credential custody so saved credentials are mediated by the user-mode keystore, service-mode outputs use runtime-provided credentials, and ad-hoc input API keys remain transient (#352).
- Wrapped every API key, password, and cached keystore password in a redacting type, so credential material renders as a marker in debug and log output and can only be serialized where a field opts in (#352).

## [0.16.5] - 2026-08-20

### Fixed

- Fixed the shared web statistics counter so completed jobs add their processed documents (#380).
- Fixed web processing with an explicit `serve` output so it no longer requires `ESDIAG_OUTPUT_URL`.

## [0.16.4] - 2026-08-07

### Changed

- Changed container builds to use `Cargo.lock` for reproducible dependency resolution.
- Updated bundled dependencies and third-party notices.
- Added required crates.io package metadata.

## [0.16.2] - 2026-08-07

### Changed

- Changed the Elasticsearch client dependency to use its crates.io release, allowing ESDiag to be published to crates.io.

## [0.16.1] - 2026-07-26

### Fixed

- Fixed index settings ingestion for clusters containing standard indices without a searchable snapshot `repository_uuid` (#362).

## [0.16.0] - 2026-07-11

### Added

- Added configurable `LOG_LEVEL` support to `esdiag-local`.
- Added service-scoped `esdiag-local restart` support for Elasticsearch, Kibana, and ESDiag.
- Added a standalone `esdiag-local` release artifact with generated local-stack state, secure lifecycle and secret commands, and checksum-verified self-updates (#359).
- Added a comprehensive LLM setup guide to document AI assistant resource configurations (#361).
- Added web, CLI, and synchronous API reporting for included diagnostics in ECK and KubernetesPlatform bundles (#336).

### Changed

- Changed standalone web processing so the `Default` output uses `ESDIAG_OUTPUT_*`, keeps collection failures visible in the job feed, fails instead of silently streaming documents to stdout when no output is configured, and generates browser-reachable localhost Kibana links.
- Persisted standalone ESDiag User-mode settings, saved jobs, hosts, and keystore state in a dedicated named volume across container recreation.
- Require Elastic security for `esdiag-local` deployments and remove the unsupported `--insecure` option (#359).
- Changed `esdiag-control` lifecycle commands to use the shared standalone implementation while retaining repository source-build workflows (#359).
- Report the actual setup failure status and output when `esdiag-control` cannot configure the local stack (#359).
- Updated Kibana asset handling to support JSON5 resources with human-readable filenames.
- Updated the local Elastic Stack default to version 9.4.2 to support agent skills (#359).
- Changed Kibana collection and setup to use the shared `kibana-sync` client and bundled asset layout (#341).
- Made embedded documentation minimally Open Knowledge Format compliant while preserving clean docs viewer rendering (#345).
- Changed documentation viewer tag filtering to expose developer-only docs when debug logging is enabled (#345).

### Fixed

- Fixed large Elasticsearch task exports and node-derived metrics ingestion so cluster sends are batched, child streams use their matching templates, and failed sends are recorded in diagnostic reports (#338).
- Fixed Logstash diagnostic processing across fixture versions and allowed Logstash sub-streams to ingest with their concrete data stream datasets (#338).
- Fixed Service Link curl parsing to remove single, double, and escaped quotes from pasted URLs and values (#326).

## [0.15.0] - 2026-06-04

### Added

- Added Tauri-based desktop app support (#253).
- Added multi-platform desktop build workflows (#268).
- Added refined desktop packaging and build workflows (#283).
- Added a built-in documentation viewer (#258).
- Added the Borealis theme system (#258).
- Added a shared `/events` stream for the web interface (#267).
- Added streaming snapshot processing and aligned snapshot data streams (#264).
- Added service and user runtime modes for web interfaces (#266).
- Added host secrets and role targeting (#269).
- Added Logstash API collection support (#274).
- Added Kibana API collection support (#275).
- Added an Advanced page for staged diagnostic workflows (#295).
- Added a Job Builder page for collection and processing (#295).
- Added saved jobs so named configurations can be persisted, listed, and re-run (#300, #317).
- Added collect-to-upload handoff support (#306).
- Added a file-based keystore unlock lease workflow shared by the CLI and web UI (#299, #306).
- Added runtime web feature gating with `--web-features` and `ESDIAG_WEB_FEATURES`.

### Changed

- Increased the long-running collection request timeout so large Elasticsearch API payloads can finish returning (#327).
- Changed diagnostic manifests to record `requested_apis` including status, response time, and response size (#322).
- Moved the Tauri desktop app root under `desktop/` while keeping root-level `cargo tauri build` and desktop packaging workflows working.
- Refined workflow card controls (#295).
- Polished workflow bundle delivery (#295).
- Refined Advanced navigation and Job Builder UI (#295).
- Renamed the web workflow route to `/advanced` and defaulted Job Builder web UI behind the `job-builder` feature (#295).
- Finalized explicit host lifecycle commands (#297, #306).
- Improved saved host authentication persistence (#306).
- Improved agentic CLI summaries and viewer-aware Kibana links (#306).

### Fixed

- Fixed Elasticsearch node stats processing to preserve lookup-enriched node identity fields.
- Fixed Elastic Cloud and GovCloud host normalization to use the documented `_main` single-resource reference (#328).

## [0.14] - 2026-02-25

### Added

- Added failure store enrichment with data stream metadata (#239).
- Added diagnostic `parent_id` propagation (#240).
- Added diagnostic orchestration metadata propagation (#240).
- Added parsed status recording for lookups (#241).
- Added lookup failure recording for lookups (#241).
- Added mapping summaries to index statistics (#243).
- Added support for skipping asset import when security is disabled (#244).
- Added streaming deserialization for large Elasticsearch diagnostics (#247).

### Changed

- Packaged embedded assets as a compressed `assets.tar.gz` archive (#245).
- Auto-generated `NOTICE.txt` in the build script (#249).
- Auto-generated an SBOM in the build script (#249).
- Optimized Raw JSON handling to reduce memory pressure during processing (#251).
- Optimized metadata pre-serialization to reduce processing overhead (#251).
- General maintenance updates refreshed dependencies and build-time tooling.

## [0.13] - 2026-02-03

### Added

- Added Kibana assets to the `setup` command (#208).
- Added Kibana setup support (#217).
- Added cluster metadata to the standardized report documents.
- Added explicit report identifier options to `process`.
- Added filename-based identifiers to `process`.
- Added issue templates.
- Added generated password output during local launch.
- Added `wait_for_completion=true` support for the API key endpoint (#225).

### Changed

- Improved imported diagnostic mappings (#223).
- Improved mapping compatibility (#219).
- Updated dashboard IDs to human-readable values (#228).
- Updated dashboard assets for imported diagnostics.
- Updated local stack defaults.
- Updated bundled Elastic Stack assets.
- Refined API key handling to support `wait_for_completion` in the server flow
  (#225).

### Fixed

- Fixed image tag environment variable handling (#209).
- Fixed host checks on host URLs (#211).
- Fixed Kibana links to use the diagnostic collection date (#212).
- Fixed transport action handling for Elasticsearch diagnostics prior to `8.0`
  (#213).
- Fixed `diagnostic.version` to use the collector version rather than the stack
  version (#214).
- Fixed missing mappings for the `diagnostic.id` field on new installations
  (#218).

## [0.12] - 2025-09-29

### Added

- Added dedicated `setup` feature support in the application (#104).
- Added dedicated `server` feature support in the application (#207).
- Added exporter statistics tracking (#207).
- Added URL-encoded diagnostic identifiers for Kibana links (#207).

### Changed

- Refactored jobs, processors, exporters, and async batch/summary channels to
  simplify the processing pipeline (#170).
- Changed the default web server port to `2501` (#207).
- Hardened local environment startup to reject root execution and improve Linux
  resource detection (#203).
- Simplified local image naming for container-based development (#204).

### Fixed

- Fixed missing warnings when running local startup as the `root` user (#205).
- Fixed Kibana filter values to use URL encoding (#206).

## [0.11] - 2025-09-17

### Added

- Added secure local environment bootstrap.
- Added health checks for the local environment.
- Added early setup validation for the local environment.
- Added Cloud API support (#175).
- Added configurable output connection limits.
- Added role-aware assets (#197).
- Added sample diagnostic bundles for testing (#199).
- Added initial index statistics test coverage (#199).

### Changed

- Renamed local environment commands from `launch` and `remove` to `up` and
  `down`.
- Reworked the processing and export pipeline around async channels, lazy task
  spawning, and dedicated workers for heavier processors.
- Updated Datastar and crate dependencies, then reverted the UI loading mode to
  restore the preferred behavior on the branch.

### Fixed

- Fixed shard statistics enrichment (#199).

## [0.10.1] - 2025-08-25

### Added

- Added the `bin/esdiag-control` script to bootstrap and manage a local
  container-based development environment (#190).

### Changed

- Refined the API key and service link server APIs (#186).
- Applied minor UX polish, documentation updates, and test cleanup across the
  early web workflow (#186).

### Fixed

- Fixed pasted diagnostic URLs with trailing periods so archive uploads do not
  fail on invalid zip paths (#177).
- Fixed ECK diagnostic path handling for correctly structured archives (#179).

[Unreleased]: https://github.com/elastic/esdiag/compare/0.17.0...main
[0.17.0]: https://github.com/elastic/esdiag/compare/0.16.5...0.17.0
[0.16.5]: https://github.com/elastic/esdiag/compare/0.16.4...0.16.5
[0.16.4]: https://github.com/elastic/esdiag/compare/0.16.2...0.16.4
[0.16.2]: https://github.com/elastic/esdiag/compare/0.16.1...0.16.2
[0.16.1]: https://github.com/elastic/esdiag/compare/0.16.0...0.16.1
[0.16.0]: https://github.com/elastic/esdiag/compare/0.15.0...0.16.0
[0.15.0]: https://github.com/elastic/esdiag/compare/0.14.2...0.15.0
[0.14]: https://github.com/elastic/esdiag/compare/0.13.0...0.14.2
[0.13]: https://github.com/elastic/esdiag/compare/0.12.0...0.13.0
[0.12]: https://github.com/elastic/esdiag/compare/0.11.1...0.12.0
[0.11]: https://github.com/elastic/esdiag/compare/0.10.2...0.11.1
[0.10.1]: https://github.com/elastic/esdiag/compare/0.10.0...0.10.2
