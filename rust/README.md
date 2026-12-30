# everruns-sdk

Rust SDK for the Everruns API.

## Call your agent from code

To call an agent from an application, use `AgentClient` with an agent key. It holds a credential that reaches one agent and nothing else. The management client (`Everruns`, below) is for managing Everruns (agents, harnesses, workspaces) with a personal access token.

```rust
use everruns_sdk::AgentClient;

// EVERRUNS_AGENT_URL and EVERRUNS_AGENT_KEY, or AgentClient::new(url, "evr_ak_...")
let agent = AgentClient::from_env()?;

// Create a session, send, wait for the turn, get the reply.
let reply = agent.run("What can you do?", None).await?;

// Act for one of your own users (the key needs `end_user`): sends `End-User`.
let alice = agent.for_end_user("customer-42");
let session = alice.create_session(Some("Billing"), None).await?;
alice.send_message(&session.id, "Where is my invoice?", Some("msg-key-1")).await?;

// Browsers never see the key: hand them a short-lived runtime token.
let token = alice.runtime_token().await?;
println!("{} (expires in {}s)", token.access_token, token.expires_in);
```

When the agent asks for something it may not do yet, show the request and answer it. Other pending requests stay open:

```rust
use everruns_sdk::PermissionScope;

let session = agent.get_session(&session_id).await?;
for pending in session.pending_approvals.unwrap_or_default() {
    if let Some(request) = &pending.permission {
        println!("{} ({:?})", request.title, request.options[0].scopes);
    }
    // Or agent.deny_tool_call(&session_id, &pending.tool_call_id, Some("Wait for Monday.")).
    agent
        .allow_tool_call(&session_id, &pending.tool_call_id, Some(PermissionScope::Once), None)
        .await?;
}
```

Also available: `card`, `list_sessions`, `get_session`, `cancel`, `list_events`, `stream_events`, `answer_questions`, `submit_tool_approvals`. A failed turn from `run` is `Error::TurnFailed`. See `examples/agent.rs`.

## Installation

```bash
cargo add everruns-sdk
```

## Quick Start

```rust
use everruns_sdk::{CreateSessionRequest, Everruns};

#[tokio::main]
async fn main() -> Result<(), everruns_sdk::Error> {
    // Uses EVERRUNS_API_KEY and optional EVERRUNS_ORG_ID environment variables
    let client = Everruns::from_env()?;

    // Create an agent
    let agent = client.agents().create(
        "Assistant",
        "You are a helpful assistant."
    ).await?;

    // Create a session
    let session = client
        .sessions()
        .create_with_options(CreateSessionRequest::new().agent_id(&agent.id))
        .await?;

    // Send a message
    client.messages().create(&session.id, "Hello!").await?;

    Ok(())
}
```

## Agent Harness

Each agent runs on a harness preset: `base`, `conversation`, `worker` or `coding`. Set it with `.harness(...)` on create or update; omit it to default to `base`. A session created from the agent runs on the agent's harness.

```rust
use everruns_sdk::{CreateAgentRequest, CreateSessionRequest};

// Create an agent on a specific harness
let agent = client
    .agents()
    .create_with_options(
        CreateAgentRequest::new("researcher", "You do deep research.")
            .harness("worker"),
    )
    .await?;

// Agent-first session: runs on the agent's harness
let session = client
    .sessions()
    .create_with_options(CreateSessionRequest::new().agent_name("researcher"))
    .await?;
```

## Harnesses & Models

List the harness presets, and browse available models to choose a `default_model_id`.

```rust
// Browse harness presets
let harnesses = client.harnesses().list().await?;
let worker = client.harnesses().get("worker").await?;

// List models to pick a default for an agent
let models = client.models().list().await?;
```

## Initial Files

```rust
use everruns_sdk::{CreateSessionRequest, InitialFile};

let session = client
    .sessions()
    .create_with_options(
        CreateSessionRequest::new()
            .agent_id(&agent.id)
            .initial_files(vec![
                InitialFile::new("/workspace/README.md", "# Demo Project\n")
                    .encoding("text")
                    .is_readonly(true),
                InitialFile::new("/workspace/src/app.py", "print(\"hello\")\n")
                    .encoding("text"),
            ]),
    )
    .await?;
```

Runnable example: [`examples/initial_files.rs`](examples/initial_files.rs)

## Workspaces

Every session owns a workspace (there is no standalone workspace creation). Read its ID from the session.

```rust
let session = client.sessions().create().await?;
let workspace = client
    .workspaces()
    .get(session.workspace_id.as_deref().expect("workspace_id"))
    .await?;

client
    .workspace_files()
    .create(&workspace.id, "/notes/welcome.md", "# Welcome\n", Some("text"))
    .await?;
let file = client
    .workspace_files()
    .read(&workspace.id, "/notes/welcome.md")
    .await?;
let files = client
    .workspace_files()
    .list(&workspace.id, None, Some(true))
    .await?;
```

Runnable example: [`examples/workspaces.rs`](examples/workspaces.rs)

## Permissions

What people allowed agents to do, and how to take it back.

```rust
use everruns_sdk::ListPermissionsOptions;

let options = ListPermissionsOptions { agent_id: Some(agent.id.clone()), ..Default::default() };
for grant in client.permissions().list(options).await? {
    println!("{}: {} ({:?})", grant.id, grant.title, grant.scope);
}
client.permissions().revoke("grant_...").await?;
```

## Memories

Memories are long-term, searchable knowledge stores for agents.

```rust
use everruns_sdk::CreateMemoryRequest;

let memory = client
    .memories()
    .create(CreateMemoryRequest::new("product-knowledge"))
    .await?;

client
    .memories()
    .create_file(&memory.id, "/facts/product.md", "# Product\n", Some("text"))
    .await?;
let results = client.memories().grep_files(&memory.id, "product", None).await?;
client.memories().sync(&memory.id).await?;
```

Runnable example: [`examples/memories.rs`](examples/memories.rs)

## Authentication

The SDK uses personal access token authentication. Set the `EVERRUNS_API_KEY` environment variable or pass the token explicitly. For personal access tokens with access to multiple organizations, set `EVERRUNS_ORG_ID` or pass `org_id` explicitly:

```rust
// From environment variable
let client = Everruns::from_env()?;
```

Or with an explicit token and organization:

```rust
let client = Everruns::builder()
    .api_key("evr_pat_...")
    .org_id("org_...")
    .build()?;
```

## Change Reasons

Record why a change was made. `with_reason` derives a client that sends the
reason with every request it makes; the server stores it in the changed
entity's history. The derived client shares the original's connection pool, and
the original stays unchanged:

```rust
client
    .with_reason("retire the unused agent")
    .agents()
    .delete("agent_123")
    .await?;

let scoped = client.with_reason("rotate prompts for the Q3 launch");
scoped.agents().apply(&id, "assistant", "You are concise.").await?;
```

The reason travels in the `Everruns-Change-Reason` header, UTF-8
percent-encoded. A blank reason sends no header. The server trims the reason and rejects it with HTTP 400 (`invalid_change_reason`) when it is longer than 1000 characters, contains control characters other than newline and tab, or looks like it contains a credential.

## Streaming Events

The SDK supports SSE streaming with automatic reconnection:

```rust
use futures::StreamExt;
use everruns_sdk::StreamOptions;

let stream = client.events().stream(
    &session.id,
    StreamOptions::default().exclude(vec!["output.message.delta".into()])
).await?;

while let Some(event) = stream.next().await {
    match event?.event_type.as_str() {
        "output.message.completed" => {
            println!("Message: {:?}", event.data);
        }
        "turn.completed" => {
            println!("Turn completed");
            break;
        }
        "turn.failed" => {
            eprintln!("Turn failed: {:?}", event.data);
            break;
        }
        _ => {}
    }
}
```

## Error Handling

```rust
use everruns_sdk::Error;

match client.agents().get("invalid-id").await {
    Ok(agent) => println!("Agent: {:?}", agent),
    Err(Error::Authentication(_)) => eprintln!("Invalid personal access token"),
    Err(Error::NotFound(_)) => eprintln!("Agent not found"),
    Err(Error::RateLimit { retry_after }) => {
        eprintln!("Rate limited, retry after {:?}", retry_after);
    }
    Err(e) => eprintln!("Error: {}", e),
}
```

## TLS Backend and Binary Size

The default `rustls-tls` feature bundles rustls and its crypto provider, so the
SDK works with no system TLS library. `native-tls` links the platform TLS stack
instead, which cuts roughly 3.4 MiB off a stripped release binary but requires
OpenSSL (or the platform equivalent) on the build and target machines.

```toml
[dependencies]
everruns-sdk = { version = "0.2", default-features = false, features = ["native-tls"] }
```

Measured on a minimal client that creates a session and streams events
(stripped release build, x86_64-linux): 6.5 MiB with `rustls-tls`,
3.0 MiB with `native-tls`.

## License

MIT
