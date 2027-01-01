# SDK Architecture

## Overview

Everruns SDKs provide typed clients for the Everruns API across multiple languages.

## Generation Strategy: Hybrid Approach

| Layer | Approach | Rationale |
|-------|----------|-----------|
| Types/Models | Auto-generated from OpenAPI | 60+ schemas, keep in sync automatically |
| HTTP Client | Hand-written (thin wrapper) | Better ergonomics, resource sub-clients |
| SSE Streaming | Hand-written | OpenAPI generators don't handle SSE well |
| Auth Utilities | Hand-written | Multiple auth methods need consistent handling |

## Per-Language Tools

| Language | Type Generator | HTTP Library | SSE Library |
|----------|----------------|--------------|-------------|
| Rust | shared repo generator | reqwest | own parser (`rust/src/sse_parser.rs`) |
| Python | shared repo generator | httpx | httpx-sse |
| TypeScript | shared repo generator | fetch/undici | eventsource-parser |

## SDK Structure (per language)

```
<lang>/
├── src/
│   ├── generated/      # Auto-generated types
│   ├── client.{ext}    # Main client class
│   ├── auth.{ext}      # Authentication utilities
│   ├── sse.{ext}       # SSE streaming
│   └── errors.{ext}    # Error types
├── examples/
└── tests/
```

## Generation Workflow

`scripts/generate.py` is the repo-level entry point for regenerating the public
model modules in Rust, Python, and TypeScript. `scripts/sdk_codegen.py` builds a
shared model representation from `openapi/openapi.json` and
`codegen/sdk-models.json`, validates `x-sdk-response-wrapper` metadata, and emits
the language-specific public types, builders, validators, and model helpers.

There is one model layer per SDK. Generated models are written directly to
`rust/src/models.rs`, `python/everruns_sdk/models.py`, and
`typescript/src/models.ts`; no separate internal OpenAPI model layer exists.

Run `just generate` after changing `openapi/openapi.json`. Run
`just generate-check` in CI or before PRs to verify generated files are current.
Run `just sync-openapi` to fetch the upstream OpenAPI mirror and regenerate.

## URL Joining

All SDKs normalize base URLs and paths to ensure correct URL construction:

### The Problem

RFC 3986 URL joining has a common pitfall:
- Without trailing slash on base: `http://host/api` + `v1/platform/agents` = `http://host/v1/platform/agents` (loses `/api`)
- With trailing slash on base: `http://host/api/` + `v1/platform/agents` = `http://host/api/v1/platform/agents` (correct)

### The Solution

Each SDK normalizes URLs at client construction:

| SDK | Base URL | Path Format | Strategy |
|-----|----------|-------------|----------|
| Rust | Add trailing `/` | `v1/platform/{path}` (relative) | `Url::join()` with normalized base |
| Python | Add trailing `/` | `v1/platform/{path}` (relative) | httpx `base_url` param |
| TypeScript | Remove trailing `/` | `/v1/platform/{path}` (absolute) | String concatenation |

### Implementation Pattern

```
// Rust/Python: ensure trailing slash, use relative paths
base = "http://host/api/"  // normalized
path = "v1/platform/agents"         // no leading slash
result = join(base, path)  // "http://host/api/v1/platform/agents"

// TypeScript: remove trailing slash, use absolute paths
base = "http://host/api"   // normalized (no trailing slash)
path = "/v1/platform/agents"        // with leading slash
result = base + path       // "http://host/api/v1/platform/agents"
```

### Testing Custom Base URLs

When testing with custom base URLs (e.g., `http://localhost:8080/api`):
- Rust/Python: Works regardless of trailing slash (normalized internally)
- TypeScript: Works regardless of trailing slash (normalized internally)

## Forward Compatibility

SDKs must handle API responses with new fields gracefully. The API may add new fields to response objects at any time without a major version bump.

### Requirements

1. **Response parsing**: Extra/unknown fields in API responses must be ignored, not cause errors
2. **Request construction**: Users should be able to construct request objects without specifying every optional field

### Per-Language Implementation

| Language | Forward Compatibility Mechanism |
|----------|--------------------------------|
| Rust | `#[non_exhaustive]` attribute on public structs |
| Python | Pydantic `BaseModel` ignores extra fields by default |
| TypeScript | Interfaces are structural; extra fields allowed |

### Rust Details

All public structs must have `#[non_exhaustive]`:
- Prevents exhaustive pattern matching on structs from external crates
- Allows adding new fields without breaking existing code
- Request structs should provide builder methods for ergonomic construction

Reference: https://doc.rust-lang.org/reference/attributes/type_system.html#the-non_exhaustive-attribute

## Platform namespace

The `Everruns` platform client keeps its configured base URL (such as
`http://localhost:9300/api`) and appends `/v1/platform` to resource paths.
SSE uses the same prefix. `AgentClient` continues using the caller-provided
agent URL directly; its execution paths and credentials do not change.
