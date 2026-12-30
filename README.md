<p align="center">
  <img src="logo.svg" alt="Everruns" width="160">
</p>

# Everruns SDK

Official client libraries for the [Everruns API](https://everruns.com). Build AI agent applications with typed, async SDKs for Rust, Python, and TypeScript.

The `Everruns` platform client uses `/api/v1/platform/`, including session
streaming. Keep the base URL at your Platform's API root, such as
`http://localhost:9300/api`; the SDK adds
the namespace. Servers also accept legacy management URLs, so existing client
releases continue working. Legacy URLs become deprecated on December 22, 2026;
that date does not automatically remove them.
`AgentClient` keeps using the published agent URL you supply.

## Installation

**Rust**
```bash
cargo add everruns-sdk
```

**Python** (3.10+)
```bash
pip install everruns-sdk
```

**TypeScript** (Node 22.23.4+, 24.22.1+, or 26.12.1+ on supported release lines)
```bash
npm install @everruns/sdk
```

## Quick Start

Set your personal access token:
```bash
export EVERRUNS_API_KEY=evr_pat_your_token_here
```

For personal access tokens with access to multiple organizations, also set:
```bash
export EVERRUNS_ORG_ID=org_your_org_id_here
```

### Rust

```rust
use everruns_sdk::{CreateSessionRequest, Everruns};
use futures::StreamExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Everruns::from_env()?;

    // Create an agent
    let agent = client.agents().create(
        "Assistant",
        "You are a helpful assistant."
    ).await?;

    // Start a session
    let session = client
        .sessions()
        .create_with_options(CreateSessionRequest::new().agent_id(&agent.id))
        .await?;

    // Send a message
    client.messages().create(&session.id, "Hello!").await?;

    // Stream the response
    let mut stream = client.events().stream(&session.id);
    while let Some(event) = stream.next().await {
        let event = event?;
        println!("{}", event.event_type);
        if event.event_type == "turn.completed" {
            break;
        }
    }

    Ok(())
}
```

### Python

```python
import asyncio
from everruns_sdk import Everruns

async def main():
    client = Everruns()

    # Create an agent
    agent = await client.agents.create(
        name="Assistant",
        system_prompt="You are a helpful assistant."
    )

    # Start a session
    session = await client.sessions.create(agent_id=agent.id)

    # Send a message
    await client.messages.create(session.id, "Hello!")

    # Stream the response
    async for event in client.events.stream(session.id):
        print(event.type)
        if event.type == "turn.completed":
            break

    await client.close()

asyncio.run(main())
```

### TypeScript

```typescript
import { Everruns } from "@everruns/sdk";

async function main() {
  const client = Everruns.fromEnv();

  // Create an agent
  const agent = await client.agents.create({
    name: "Assistant",
    systemPrompt: "You are a helpful assistant.",
  });

  // Start a session
  const session = await client.sessions.create({ agentId: agent.id });

  // Send a message
  await client.messages.create(session.id, "Hello!");

  // Stream the response
  for await (const event of client.events.stream(session.id)) {
    console.log(event.type);
    if (event.type === "turn.completed") break;
  }
}

main();
```

## Features

- **Consistent API** across Rust, Python, and TypeScript
- **Async/await** patterns throughout
- **SSE streaming** with automatic reconnection
- **Typed models** generated from OpenAPI spec
- **Sub-client organization**: `.agents()`, `.sessions()`, `.messages()`, `.events()`, `.workspaces()`, `.workspace_files()`, `.memories()`, `.permissions()`

## API Coverage

| Resource | Operations |
|----------|------------|
| Agents | Create, list, get, update, archive, analyze |
| Sessions | Create, list, get, update, delete, cancel |
| Messages | Create, list |
| Events | Poll, stream (SSE) |
| Capabilities | List, get, guardrail examples, guardrail dry-run |
| Workspaces | List, get, update, archive (each session owns its workspace) |
| Filesystem | List, read, write workspace files |
| Memories | Create, list, get, update, archive, sync, file operations |
| Permissions | List what agents were allowed, revoke, answer a request |
| Images | Upload, retrieve |

## Event Types

| Category | Events |
|----------|--------|
| Input | `input.message` |
| Output | `output.message.started`, `output.message.delta`, `output.message.completed` |
| Turn | `turn.started`, `turn.completed`, `turn.failed`, `turn.cancelled` |
| Tool | `tool.started`, `tool.completed` |

## Authentication

All SDKs read the personal access token from `EVERRUNS_API_KEY` by default. Multi-org token users can set `EVERRUNS_ORG_ID` or pass an explicit organization ID:

```rust
// Rust
let client = Everruns::builder()
    .api_key("evr_pat_...")
    .org_id("org_...")
    .build()?;
```

```python
# Python
client = Everruns(api_key="evr_pat_...", org_id="org_...")
```

```typescript
// TypeScript
const client = new Everruns({ apiKey: "evr_pat_...", orgId: "org_..." });
```

## Change Reasons

Mutations can carry a reason that the server records in the changed entity's
history. Derive a client scoped to the reason; the original stays unchanged:

```rust
// Rust
client.with_reason("retire the unused agent").agents().delete("agent_123").await?;
```

```python
# Python
await client.with_reason("retire the unused agent").agents.delete("agent_123")
```

```typescript
// TypeScript
await client.withReason("retire the unused agent").agents.delete("agent_123");
```

The reason is sent as the `Everruns-Change-Reason` header, UTF-8
percent-encoded; the server accepts up to 1000 characters.

## Error Handling

Consistent error types across all SDKs:

| Error | Description |
|-------|-------------|
| `AuthenticationError` | Invalid or missing personal access token |
| `NotFoundError` | Resource not found (404) |
| `RateLimitError` | Rate limited (429), includes `retry_after` |
| `ApiError` | General API errors |

## Documentation

- [Getting Started](docs/getting-started.md)
- [Connect an AG-UI client](docs/ag-ui.md)

## Examples

See the [`cookbook/`](cookbook/) directory for runnable examples, including a complete [Dad Jokes agent](cookbook/rust/README.md) in Rust.

Each SDK also has basic examples:
- [`rust/examples/basic.rs`](rust/examples/basic.rs)
- [`rust/examples/initial_files.rs`](rust/examples/initial_files.rs)
- [`python/examples/basic.py`](python/examples/basic.py)
- [`python/examples/initial_files.py`](python/examples/initial_files.py)
- [`typescript/examples/basic.ts`](typescript/examples/basic.ts)
- [`typescript/examples/initial-files.ts`](typescript/examples/initial-files.ts)

## Development

```bash
just setup    # Install dependencies for all SDKs
just generate # Regenerate public models from OpenAPI
just test     # Run all tests
just lint     # Run all linters
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for development guidelines.

## Ecosystem

The Everruns SDK is part of [Everruns](https://everruns.com/projects/), a free, non-commercial
community ecosystem of open-source AI projects by
[Mykhailo Chalyi](https://chaliy.name) and contributors. Questions, ideas and
research discussion are welcome on [Discord](https://everruns.com/discord).

## License

MIT
