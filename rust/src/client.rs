//! Main client for Everruns API

use crate::auth::ApiKey;
use crate::error::{Error, Result};
use crate::models::*;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use url::Url;

const DEFAULT_BASE_URL: &str = "http://localhost:9300/api";

/// Request header carrying a change reason. The server records it in the
/// changed entity's history.
pub const CHANGE_REASON_HEADER: &str = "Everruns-Change-Reason";

/// Longest change reason the server accepts, in characters.
pub const MAX_CHANGE_REASON_CHARS: usize = 1000;

/// Main client for interacting with the Everruns API
#[derive(Clone)]
pub struct Everruns {
    http: reqwest::Client,
    base_url: Url,
    api_key: ApiKey,
    org_id: Option<HeaderValue>,
    change_reason: Option<HeaderValue>,
}

/// Builder for configuring an Everruns client.
#[derive(Debug, Clone)]
pub struct EverrunsBuilder {
    api_key: Option<ApiKey>,
    base_url: String,
    org_id: Option<String>,
}

impl Default for EverrunsBuilder {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: DEFAULT_BASE_URL.to_string(),
            org_id: std::env::var("EVERRUNS_ORG_ID")
                .ok()
                .filter(|org_id| !org_id.is_empty()),
        }
    }
}

impl EverrunsBuilder {
    /// Set the API key.
    pub fn api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(ApiKey::new(api_key));
        self
    }

    /// Set the API base URL.
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Set the organization id sent as `X-Org-Id` on every request.
    pub fn org_id(mut self, org_id: impl Into<String>) -> Self {
        self.org_id = Some(org_id.into());
        self
    }

    /// Build the client.
    pub fn build(self) -> Result<Everruns> {
        let api_key = match self.api_key {
            Some(api_key) => api_key,
            None => ApiKey::from_env()?,
        };
        Everruns::with_api_key_url_and_org_id(api_key, &self.base_url, self.org_id)
    }
}

impl Everruns {
    /// Create a new client builder.
    pub fn builder() -> EverrunsBuilder {
        EverrunsBuilder::default()
    }

    /// Create a new client with explicit API key
    pub fn new(api_key: impl Into<String>) -> Result<Self> {
        Self::builder().api_key(api_key).build()
    }

    /// Create a new client using environment variables.
    ///
    /// Reads `EVERRUNS_API_KEY` (required) and `EVERRUNS_API_URL` (optional).
    pub fn from_env() -> Result<Self> {
        let base_url =
            std::env::var("EVERRUNS_API_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.to_string());
        Self::builder().base_url(base_url).build()
    }

    /// Create a new client with a custom base URL
    pub fn with_base_url(api_key: impl Into<String>, base_url: &str) -> Result<Self> {
        Self::builder().api_key(api_key).base_url(base_url).build()
    }

    /// Create a new client with an organization id.
    pub fn with_org_id(api_key: impl Into<String>, org_id: impl Into<String>) -> Result<Self> {
        Self::builder().api_key(api_key).org_id(org_id).build()
    }

    /// Create a new client with a custom base URL and organization id.
    pub fn with_base_url_and_org_id(
        api_key: impl Into<String>,
        base_url: &str,
        org_id: impl Into<String>,
    ) -> Result<Self> {
        Self::builder()
            .api_key(api_key)
            .base_url(base_url)
            .org_id(org_id)
            .build()
    }

    /// Create a new client with an ApiKey instance
    pub fn with_api_key(api_key: ApiKey) -> Result<Self> {
        Self::with_api_key_url_and_org_id(
            api_key,
            DEFAULT_BASE_URL,
            EverrunsBuilder::default().org_id,
        )
    }

    fn with_api_key_url_and_org_id(
        api_key: ApiKey,
        base_url: &str,
        org_id: Option<String>,
    ) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?;

        // Ensure base URL has trailing slash for correct URL joining.
        // Url::join follows RFC 3986: without trailing slash, relative paths
        // replace the last path segment instead of appending.
        // Example: "http://host/api" + "v1/x" = "http://host/v1/x" (wrong)
        //          "http://host/api/" + "v1/x" = "http://host/api/v1/x" (correct)
        let normalized = if base_url.ends_with('/') {
            base_url.to_string()
        } else {
            format!("{}/", base_url)
        };
        let base_url = Url::parse(&normalized)?;
        let org_id = org_id
            .map(|org_id| {
                if org_id.is_empty() {
                    return Err(Error::Validation("org_id cannot be empty".to_string()));
                }
                HeaderValue::from_str(&org_id)
                    .map_err(|err| Error::Validation(format!("invalid org_id header: {err}")))
            })
            .transpose()?;

        Ok(Self {
            http,
            base_url,
            api_key,
            org_id,
            change_reason: None,
        })
    }

    /// Derive a client that records `reason` as the change reason of every
    /// request it sends.
    ///
    /// The derived client shares this client's connection pool and settings;
    /// `self` is left unchanged. The reason travels in the
    /// `Everruns-Change-Reason` header, UTF-8 percent-encoded, and lands in the
    /// changed entity's history. A blank reason sends no header.
    ///
    /// The server trims the reason and rejects (HTTP 400,
    /// `invalid_change_reason`) one longer than [`MAX_CHANGE_REASON_CHARS`]
    /// characters, one with control characters other than newline and tab, or
    /// one that looks like it contains a credential.
    ///
    /// ```rust,no_run
    /// # async fn run(client: everruns_sdk::Everruns) -> everruns_sdk::error::Result<()> {
    /// client
    ///     .with_reason("retire the unused agent")
    ///     .agents()
    ///     .delete("agent_123")
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_reason(&self, reason: impl AsRef<str>) -> Self {
        let reason = reason.as_ref().trim();
        let change_reason = (!reason.is_empty()).then(|| {
            // Percent-encoded output is ASCII, so it is always a valid header value.
            HeaderValue::from_str(&encode_change_reason(reason)).expect("ASCII header value")
        });
        Self {
            change_reason,
            ..self.clone()
        }
    }

    /// Get the agents client
    pub fn agents(&self) -> AgentsClient<'_> {
        AgentsClient { client: self }
    }

    /// Get the sessions client
    pub fn sessions(&self) -> SessionsClient<'_> {
        SessionsClient { client: self }
    }

    /// Get the messages client
    pub fn messages(&self) -> MessagesClient<'_> {
        MessagesClient { client: self }
    }

    /// Get the events client
    pub fn events(&self) -> EventsClient<'_> {
        EventsClient { client: self }
    }

    /// Get the capabilities client
    pub fn capabilities(&self) -> CapabilitiesClient<'_> {
        CapabilitiesClient { client: self }
    }

    /// Get the harnesses client
    pub fn harnesses(&self) -> HarnessesClient<'_> {
        HarnessesClient { client: self }
    }

    /// Get the models client
    pub fn models(&self) -> ModelsClient<'_> {
        ModelsClient { client: self }
    }

    /// Get the workspaces client
    pub fn workspaces(&self) -> WorkspacesClient<'_> {
        WorkspacesClient { client: self }
    }

    /// Get the workspace files client
    pub fn workspace_files(&self) -> WorkspaceFilesClient<'_> {
        WorkspaceFilesClient { client: self }
    }

    /// Get the memories client
    pub fn memories(&self) -> MemoriesClient<'_> {
        MemoriesClient { client: self }
    }

    /// Get the permissions client
    pub fn permissions(&self) -> PermissionsClient<'_> {
        PermissionsClient { client: self }
    }

    /// Get the connections client
    pub fn connections(&self) -> ConnectionsClient<'_> {
        ConnectionsClient { client: self }
    }

    /// Get the budgets client
    pub fn budgets(&self) -> BudgetsClient<'_> {
        BudgetsClient { client: self }
    }

    pub(crate) fn url(&self, path: &str) -> Url {
        // Use relative path (no leading slash) for correct joining with base URL.
        // The path parameter starts with "/" (e.g., "/agents"), so we strip it.
        let path_without_slash = path.strip_prefix('/').unwrap_or(path);
        let full_path = format!("v1/platform/{}", path_without_slash);
        self.base_url.join(&full_path).expect("valid URL")
    }

    pub(crate) fn auth_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(self.api_key.expose()).expect("valid header"),
        );
        if let Some(org_id) = &self.org_id {
            headers.insert("X-Org-Id", org_id.clone());
        }
        if let Some(reason) = &self.change_reason {
            headers.insert(CHANGE_REASON_HEADER, reason.clone());
        }
        headers
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = self.auth_headers();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers
    }

    /// Send a request and return the response body.
    ///
    /// Deliberately non-generic: every typed helper funnels through this one
    /// copy of the send-and-check machinery instead of monomorphizing it per
    /// request and response type, which is what the code costs a consumer's
    /// binary.
    async fn send(&self, req: reqwest::RequestBuilder) -> Result<String> {
        send_request(req).await
    }

    /// Send a request and deserialize the response body.
    async fn send_json<T: serde::de::DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T> {
        let body = self.send(req).await?;
        Ok(serde_json::from_str(&body)?)
    }

    /// Send a request that has no response body worth reading.
    async fn send_empty(&self, req: reqwest::RequestBuilder) -> Result<()> {
        self.send(req).await?;
        Ok(())
    }

    fn json_body(
        &self,
        req: reqwest::RequestBuilder,
        body: &impl serde::Serialize,
    ) -> Result<reqwest::RequestBuilder> {
        Ok(req.headers(self.headers()).body(serde_json::to_vec(body)?))
    }

    fn text_body(&self, req: reqwest::RequestBuilder, body: &str) -> reqwest::RequestBuilder {
        let mut headers = self.auth_headers();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        req.headers(headers).body(body.to_string())
    }

    pub(crate) async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.get_url(self.url(path)).await
    }

    pub(crate) async fn get_url<T: serde::de::DeserializeOwned>(&self, url: Url) -> Result<T> {
        self.send_json(self.http.get(url).headers(self.headers()))
            .await
    }

    pub(crate) async fn post<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let req = self.json_body(self.http.post(self.url(path)), body)?;
        self.send_json(req).await
    }

    pub(crate) async fn patch<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let req = self.json_body(self.http.patch(self.url(path)), body)?;
        self.send_json(req).await
    }

    pub(crate) async fn post_text<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &str,
    ) -> Result<T> {
        self.post_text_url(self.url(path), body).await
    }

    pub(crate) async fn post_text_url<T: serde::de::DeserializeOwned>(
        &self,
        url: Url,
        body: &str,
    ) -> Result<T> {
        let req = self.text_body(self.http.post(url), body);
        self.send_json(req).await
    }

    pub(crate) async fn get_text(&self, path: &str) -> Result<String> {
        self.send(self.http.get(self.url(path)).headers(self.headers()))
            .await
    }

    pub(crate) async fn put<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let req = self.json_body(self.http.put(self.url(path)), body)?;
        self.send_json(req).await
    }

    pub(crate) async fn put_empty(&self, path: &str) -> Result<()> {
        self.send_empty(self.http.put(self.url(path)).headers(self.headers()))
            .await
    }

    pub(crate) async fn put_no_body<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T> {
        self.send_json(self.http.put(self.url(path)).headers(self.headers()))
            .await
    }

    pub(crate) async fn delete_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T> {
        self.send_json(self.http.delete(self.url(path)).headers(self.headers()))
            .await
    }

    pub(crate) async fn delete(&self, path: &str) -> Result<()> {
        self.send_empty(self.http.delete(self.url(path)).headers(self.headers()))
            .await
    }

    pub(crate) async fn delete_url<T: serde::de::DeserializeOwned>(&self, url: Url) -> Result<T> {
        self.send_json(self.http.delete(url).headers(self.headers()))
            .await
    }

    /// Get the SSE URL for a session
    pub(crate) fn sse_url(
        &self,
        session_id: &str,
        since_id: Option<&str>,
        types: &[&str],
        exclude: &[&str],
    ) -> Url {
        append_sse_query(
            self.url(&format!("/sessions/{}/sse", session_id)),
            since_id,
            types,
            exclude,
        )
    }
}

/// Send a request and return the body of a successful response, or the API
/// error of a failed one. Shared by the management and agent clients.
pub(crate) async fn send_request(req: reqwest::RequestBuilder) -> Result<String> {
    let resp = req.send().await?;
    let status = resp.status();

    if status.is_success() {
        Ok(resp.text().await?)
    } else {
        let body = resp.text().await.unwrap_or_default();
        Err(Error::from_api_response(status.as_u16(), &body))
    }
}

/// Add the SSE resume and filter query parameters to a session `/sse` URL.
pub(crate) fn append_sse_query(
    mut url: Url,
    since_id: Option<&str>,
    types: &[&str],
    exclude: &[&str],
) -> Url {
    if let Some(id) = since_id {
        url.query_pairs_mut().append_pair("since_id", id);
    }
    for t in types {
        url.query_pairs_mut().append_pair("types", t);
    }
    for e in exclude {
        url.query_pairs_mut().append_pair("exclude", e);
    }
    url
}

/// Percent-encode a change reason as UTF-8, leaving only RFC 3986 unreserved
/// characters bare: the encoding the server's decoder and the Everruns CLI use.
/// `+` is encoded rather than read as a space.
pub(crate) fn encode_change_reason(reason: &str) -> String {
    encode_path_segment(reason)
}

/// Percent-encode every byte outside the RFC 3986 unreserved set, so the value
/// is safe as one URL path segment (an emoji, or a custom emoji like `:party:`).
pub(crate) fn encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn reaction_path(session_id: &str, message_id: &str, emoji: &str) -> String {
    format!(
        "/sessions/{}/messages/{}/reactions/{}",
        session_id,
        message_id,
        encode_path_segment(emoji)
    )
}

/// Validate the harness preset name on an agent create/apply request.
fn validate_agent_harness(req: &CreateAgentRequest) -> Result<()> {
    if let Some(ref name) = req.harness {
        validate_harness_name(name)?;
    }
    Ok(())
}

/// Client for agent operations
pub struct AgentsClient<'a> {
    client: &'a Everruns,
}

impl<'a> AgentsClient<'a> {
    /// List all agents
    pub async fn list(&self) -> Result<ListResponse<Agent>> {
        self.client.get("/agents").await
    }

    /// List agents matching a search query (case-insensitive name/description match)
    pub async fn search(&self, query: &str) -> Result<ListResponse<Agent>> {
        let mut url = self.client.url("/agents");
        url.query_pairs_mut().append_pair("search", query);
        self.client.get_url(url).await
    }

    /// Get an agent by ID
    pub async fn get(&self, id: &str) -> Result<Agent> {
        self.client.get(&format!("/agents/{}", id)).await
    }

    /// Get aggregate usage stats for an agent.
    pub async fn stats(&self, id: &str) -> Result<ResourceStats> {
        self.client.get(&format!("/agents/{}/stats", id)).await
    }

    /// List recent behavioral health check runs for an agent.
    pub async fn list_health_checks(&self, id: &str) -> Result<Vec<HealthCheckRun>> {
        self.client
            .get(&format!("/agents/{}/health-checks", id))
            .await
    }

    /// Trigger a behavioral health check for an agent.
    pub async fn trigger_health_check(&self, id: &str) -> Result<HealthCheckRun> {
        self.client
            .post::<HealthCheckRun, _>(&format!("/agents/{}/health-checks", id), &())
            .await
    }

    /// Get a single health check run for an agent.
    pub async fn get_health_check(&self, id: &str, run_id: &str) -> Result<HealthCheckRun> {
        self.client
            .get(&format!("/agents/{}/health-checks/{}", id, run_id))
            .await
    }

    /// Create a new agent with a server-assigned ID.
    ///
    /// `name` is the addressable slug (e.g. `"customer-support"`), validated
    /// against `[a-z0-9]+(-[a-z0-9]+)*`, max 64 chars.
    pub async fn create(&self, name: &str, system_prompt: &str) -> Result<Agent> {
        validate_agent_name(name)?;
        let req = CreateAgentRequest::new(name, system_prompt);
        self.client.post("/agents", &req).await
    }

    /// Create an agent with full options
    pub async fn create_with_options(&self, req: CreateAgentRequest) -> Result<Agent> {
        validate_agent_name(&req.name)?;
        validate_agent_harness(&req)?;
        self.client.post("/agents", &req).await
    }

    /// Create or update an agent with a client-supplied ID (upsert).
    ///
    /// If an agent with the given ID exists, it is updated.
    /// If not, a new agent is created with that ID.
    ///
    /// Use [`generate_agent_id`] to create a properly formatted ID.
    pub async fn apply(&self, id: &str, name: &str, system_prompt: &str) -> Result<Agent> {
        validate_agent_name(name)?;
        let req = CreateAgentRequest::new(name, system_prompt).id(id);
        self.client.post("/agents", &req).await
    }

    /// Create or update an agent with full options (upsert by ID).
    ///
    /// The `id` parameter is set on the request, overriding any existing value.
    pub async fn apply_with_options(&self, id: &str, req: CreateAgentRequest) -> Result<Agent> {
        validate_agent_name(&req.name)?;
        validate_agent_harness(&req)?;
        let req = req.id(id);
        self.client.post("/agents", &req).await
    }

    /// Create or update an agent by name (upsert).
    ///
    /// If an agent with the given `name` exists in the org, it is updated.
    /// If not, a new agent is created with that name.
    pub async fn apply_by_name(&self, name: &str, system_prompt: &str) -> Result<Agent> {
        validate_agent_name(name)?;
        let req = CreateAgentRequest::new(name, system_prompt);
        self.client.post("/agents", &req).await
    }

    /// Create or update an agent by name with full options (upsert).
    pub async fn apply_by_name_with_options(&self, req: CreateAgentRequest) -> Result<Agent> {
        validate_agent_name(&req.name)?;
        validate_agent_harness(&req)?;
        self.client.post("/agents", &req).await
    }

    /// Copy an agent, creating a new agent with the same configuration
    pub async fn copy(&self, id: &str) -> Result<Agent> {
        self.client
            .post::<Agent, _>(&format!("/agents/{}/copy", id), &())
            .await
    }

    /// Delete (archive) an agent
    pub async fn delete(&self, id: &str) -> Result<()> {
        self.client.delete(&format!("/agents/{}", id)).await
    }

    /// Import an agent from Markdown, YAML, JSON, or plain text
    pub async fn import(&self, content: &str) -> Result<Agent> {
        self.client.post_text("/agents/import", content).await
    }

    /// Import an agent from a built-in example.
    pub async fn import_example(&self, example_name: &str) -> Result<Agent> {
        let mut url = self.client.url("/agents/import");
        url.query_pairs_mut()
            .append_pair("from-example", example_name);
        self.client.post_text_url(url, "").await
    }

    /// Export an agent as Markdown with YAML front matter
    pub async fn export(&self, id: &str) -> Result<String> {
        self.client
            .get_text(&format!("/agents/{}/export", id))
            .await
    }

    /// Run advisory checks against an agent shape.
    pub async fn analyze(&self, req: AnalyzeAgentRequest) -> Result<AgentAnalysisResponse> {
        self.client.post("/agents/analyze", &req).await
    }
}

/// Client for session operations
pub struct SessionsClient<'a> {
    client: &'a Everruns,
}

impl<'a> SessionsClient<'a> {
    /// List all sessions
    pub async fn list(&self) -> Result<ListResponse<Session>> {
        self.client.get("/sessions").await
    }

    /// List sessions matching a search query (case-insensitive title match)
    pub async fn search(&self, query: &str) -> Result<ListResponse<Session>> {
        let mut url = self.client.url("/sessions");
        url.query_pairs_mut().append_pair("search", query);
        self.client.get_url(url).await
    }

    /// Get a session by ID
    pub async fn get(&self, id: &str) -> Result<Session> {
        self.client.get(&format!("/sessions/{}", id)).await
    }

    /// Create a new session (server defaults to the `base` harness)
    ///
    /// To call an agent from an application, prefer [`AgentClient`](crate::AgentClient)
    /// with an agent key: it holds a credential that reaches one agent only.
    /// This management client, with a personal access token, is for managing
    /// Everruns (agents, harnesses, workspaces).
    pub async fn create(&self) -> Result<Session> {
        let req = CreateSessionRequest::new();
        self.client.post("/sessions", &req).await
    }

    /// Create a session with full options
    pub async fn create_with_options(&self, req: CreateSessionRequest) -> Result<Session> {
        if let Some(ref name) = req.harness {
            validate_harness_name(name)?;
        }
        if req.agent_id.is_some() && req.agent_name.is_some() {
            return Err(Error::Validation(
                "Cannot specify both agent_id and agent_name".to_string(),
            ));
        }
        if let Some(ref name) = req.agent_name {
            validate_agent_name(name)?;
        }
        self.client.post("/sessions", &req).await
    }

    /// Delete a session
    pub async fn delete(&self, id: &str) -> Result<()> {
        self.client.delete(&format!("/sessions/{}", id)).await
    }

    /// Cancel the current turn in a session
    pub async fn cancel(&self, id: &str) -> Result<()> {
        self.client
            .post::<serde_json::Value, _>(&format!("/sessions/{}/cancel", id), &())
            .await?;
        Ok(())
    }

    /// Pin a session for the current user
    pub async fn pin(&self, id: &str) -> Result<()> {
        self.client
            .put_empty(&format!("/sessions/{}/pin", id))
            .await
    }

    /// Unpin a session for the current user
    pub async fn unpin(&self, id: &str) -> Result<()> {
        self.client.delete(&format!("/sessions/{}/pin", id)).await
    }

    /// List budgets for a session
    pub async fn budgets(&self, id: &str) -> Result<Vec<Budget>> {
        self.client.get(&format!("/sessions/{}/budgets", id)).await
    }

    /// Check all budgets in hierarchy for a session
    pub async fn budget_check(&self, id: &str) -> Result<BudgetCheckResult> {
        self.client
            .get(&format!("/sessions/{}/budget-check", id))
            .await
    }

    /// Resume paused budgets for a session
    pub async fn resume(&self, id: &str) -> Result<ResumeSessionResponse> {
        self.client
            .post::<ResumeSessionResponse, _>(&format!("/sessions/{}/resume", id), &())
            .await
    }

    /// Batch-set encrypted secrets for a session
    pub async fn set_secrets(
        &self,
        id: &str,
        secrets: &std::collections::HashMap<String, String>,
    ) -> Result<()> {
        let req = SetSecretsRequest::new(secrets.clone());
        self.client
            .put::<serde_json::Value, _>(&format!("/sessions/{}/storage/secrets", id), &req)
            .await?;
        Ok(())
    }

    /// Export a session's messages as JSONL
    pub async fn export(&self, id: &str) -> Result<String> {
        self.client
            .get_text(&format!("/sessions/{}/export", id))
            .await
    }
}

/// Client for message operations
pub struct MessagesClient<'a> {
    client: &'a Everruns,
}

impl<'a> MessagesClient<'a> {
    /// List messages in a session
    pub async fn list(&self, session_id: &str) -> Result<ListResponse<Message>> {
        self.client
            .get(&format!("/sessions/{}/messages", session_id))
            .await
    }

    /// Create a new message (send text)
    ///
    /// To call an agent from an application, prefer
    /// [`AgentClient::send_message`](crate::AgentClient::send_message) or
    /// [`AgentClient::run`](crate::AgentClient::run) with an agent key. This management
    /// client, with a personal access token, is for managing Everruns.
    pub async fn create(&self, session_id: &str, text: &str) -> Result<Message> {
        let req = CreateMessageRequest::user_text(text);
        self.client
            .post(&format!("/sessions/{}/messages", session_id), &req)
            .await
    }

    /// Add the caller's reaction to a message. Idempotent: `changed` is false
    /// when the reaction was already there. `emoji` is one Unicode emoji or a
    /// custom emoji as `:name:`; it is percent-encoded into the path.
    pub async fn react(
        &self,
        session_id: &str,
        message_id: &str,
        emoji: &str,
    ) -> Result<ReactionChange> {
        self.client
            .put_no_body(&reaction_path(session_id, message_id, emoji))
            .await
    }

    /// Remove the caller's reaction from a message. Idempotent.
    pub async fn unreact(
        &self,
        session_id: &str,
        message_id: &str,
        emoji: &str,
    ) -> Result<ReactionChange> {
        self.client
            .delete_json(&reaction_path(session_id, message_id, emoji))
            .await
    }

    /// List per-message reaction summaries for a session.
    pub async fn reactions(&self, session_id: &str) -> Result<Vec<MessageReactions>> {
        self.client
            .get(&format!("/sessions/{}/reactions", session_id))
            .await
    }

    /// Send tool results back to the session.
    ///
    /// Use this after receiving tool calls from a `tool.call_requested`
    /// event to provide results from locally-executed tools.
    pub async fn create_tool_results(
        &self,
        session_id: &str,
        results: Vec<ContentPart>,
    ) -> Result<SubmitToolResultsResponse> {
        let tool_results = results
            .into_iter()
            .map(|part| match part {
                ContentPart::ToolResult {
                    tool_call_id,
                    result,
                    error,
                } => Ok(ClientToolResult {
                    tool_call_id,
                    result,
                    error,
                }),
                _ => Err(Error::Validation(
                    "create_tool_results accepts only tool_result content parts".to_string(),
                )),
            })
            .collect::<Result<Vec<_>>>()?;
        let req = SubmitToolResultsRequest { tool_results };
        let path = format!("/sessions/{}/tool-results", session_id);
        let mut delay = std::time::Duration::from_millis(100);
        for attempt in 0..=5 {
            match self.client.post(&path, &req).await {
                Err(err) if attempt < 5 && is_tool_results_pending_conflict(&err) => {
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2);
                }
                result => return result,
            }
        }
        unreachable!()
    }

    /// Create a message with full options
    pub async fn create_with_options(
        &self,
        session_id: &str,
        req: CreateMessageRequest,
    ) -> Result<Message> {
        self.client
            .post(&format!("/sessions/{}/messages", session_id), &req)
            .await
    }
}

fn is_tool_results_pending_conflict(error: &Error) -> bool {
    match error {
        Error::Api {
            status, message, ..
        } => *status == 409 && message.contains("not waiting for tool results"),
        _ => false,
    }
}

/// Client for event operations
pub struct EventsClient<'a> {
    client: &'a Everruns,
}

/// Options for listing events with filtering and pagination
#[derive(Debug, Clone, Default)]
pub struct ListEventsOptions {
    /// Return events after this event ID
    pub since_id: Option<String>,
    /// Positive type filter
    pub types: Vec<String>,
    /// Event types to exclude
    pub exclude: Vec<String>,
    /// Max events to return (backward pagination)
    pub limit: Option<u32>,
    /// Cursor for backward pagination: only return events with sequence < this value
    pub before_sequence: Option<i32>,
    /// Forward cursor: only return events with sequence > this value
    pub after_sequence: Option<i32>,
    /// Anchor event ID for centered windows
    pub around: Option<String>,
    /// Events to return on each side of around
    pub window: Option<u32>,
    /// Lower created_at bound (RFC 3339)
    pub from_ts: Option<String>,
    /// Upper created_at bound (RFC 3339)
    pub to_ts: Option<String>,
    /// Filter by turn ID
    pub turn_id: Option<String>,
    /// Filter by execution ID
    pub exec_id: Option<String>,
    /// Filter by trace ID
    pub trace_id: Option<String>,
    /// Tag any-match filter
    pub tags: Vec<String>,
    /// Filter tool events by tool name
    pub tool_name: Option<String>,
    /// Full-text search query
    pub q: Option<String>,
    /// Return newest first when true
    pub order_desc: Option<bool>,
}

impl<'a> EventsClient<'a> {
    /// List events in a session
    pub async fn list(&self, session_id: &str) -> Result<ListResponse<Event>> {
        self.client
            .get(&format!("/sessions/{}/events", session_id))
            .await
    }

    /// List events with options (filtering, backward pagination)
    pub async fn list_with_options(
        &self,
        session_id: &str,
        options: &ListEventsOptions,
    ) -> Result<ListResponse<Event>> {
        let mut url = self.client.url(&format!("/sessions/{}/events", session_id));
        if let Some(since_id) = &options.since_id {
            url.query_pairs_mut().append_pair("since_id", since_id);
        }
        for t in &options.types {
            url.query_pairs_mut().append_pair("types", t);
        }
        for e in &options.exclude {
            url.query_pairs_mut().append_pair("exclude", e);
        }
        if let Some(limit) = options.limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
        }
        if let Some(seq) = options.before_sequence {
            url.query_pairs_mut()
                .append_pair("before_sequence", &seq.to_string());
        }
        if let Some(seq) = options.after_sequence {
            url.query_pairs_mut()
                .append_pair("after_sequence", &seq.to_string());
        }
        if let Some(around) = &options.around {
            url.query_pairs_mut().append_pair("around", around);
        }
        if let Some(window) = options.window {
            url.query_pairs_mut()
                .append_pair("window", &window.to_string());
        }
        if let Some(from_ts) = &options.from_ts {
            url.query_pairs_mut().append_pair("from_ts", from_ts);
        }
        if let Some(to_ts) = &options.to_ts {
            url.query_pairs_mut().append_pair("to_ts", to_ts);
        }
        if let Some(turn_id) = &options.turn_id {
            url.query_pairs_mut().append_pair("turn_id", turn_id);
        }
        if let Some(exec_id) = &options.exec_id {
            url.query_pairs_mut().append_pair("exec_id", exec_id);
        }
        if let Some(trace_id) = &options.trace_id {
            url.query_pairs_mut().append_pair("trace_id", trace_id);
        }
        for tag in &options.tags {
            url.query_pairs_mut().append_pair("tags", tag);
        }
        if let Some(tool_name) = &options.tool_name {
            url.query_pairs_mut().append_pair("tool_name", tool_name);
        }
        if let Some(q) = &options.q {
            url.query_pairs_mut().append_pair("q", q);
        }
        if let Some(order_desc) = options.order_desc {
            url.query_pairs_mut()
                .append_pair("order_desc", &order_desc.to_string());
        }
        self.client.get_url(url).await
    }

    /// Stream events from a session via SSE
    pub fn stream(&self, session_id: &str) -> crate::sse::EventStream {
        crate::sse::EventStream::new(
            self.client.clone(),
            session_id.to_string(),
            crate::sse::StreamOptions::default(),
        )
    }

    /// Stream events with options
    pub fn stream_with_options(
        &self,
        session_id: &str,
        options: crate::sse::StreamOptions,
    ) -> crate::sse::EventStream {
        crate::sse::EventStream::new(self.client.clone(), session_id.to_string(), options)
    }
}

/// Client for capability operations
pub struct CapabilitiesClient<'a> {
    client: &'a Everruns,
}

/// Options for listing capabilities with pagination and search.
#[derive(Debug, Clone, Default)]
pub struct ListCapabilitiesOptions {
    /// Search by capability name or description.
    pub search: Option<String>,
    /// Pagination offset.
    pub offset: Option<u32>,
    /// Page size.
    pub limit: Option<u32>,
}

impl<'a> CapabilitiesClient<'a> {
    /// List all available capabilities
    pub async fn list(&self) -> Result<ListResponse<CapabilityInfo>> {
        self.client.get("/capabilities").await
    }

    /// List capabilities with pagination and search options.
    pub async fn list_with_options(
        &self,
        options: &ListCapabilitiesOptions,
    ) -> Result<ListResponse<CapabilityInfo>> {
        let mut url = self.client.url("/capabilities");
        if let Some(ref search) = options.search {
            url.query_pairs_mut().append_pair("search", search);
        }
        if let Some(offset) = options.offset {
            url.query_pairs_mut()
                .append_pair("offset", &offset.to_string());
        }
        if let Some(limit) = options.limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
        }
        self.client.get_url(url).await
    }

    /// Get a specific capability by ID
    pub async fn get(&self, id: &str) -> Result<CapabilityInfo> {
        self.client.get(&format!("/capabilities/{}", id)).await
    }

    /// List adoptable guardrail presets.
    pub async fn list_guardrail_examples(&self) -> Result<GuardrailExamplesResponse> {
        self.client.get("/capabilities/guardrails/examples").await
    }

    /// Evaluate a guardrails config against sample content.
    pub async fn dry_run_guardrails(
        &self,
        req: GuardrailsDryRunRequest,
    ) -> Result<GuardrailsDryRunResponse> {
        self.client
            .post("/capabilities/guardrails/dry-run", &req)
            .await
    }
}

/// Read-only client for the harness presets agents run on
pub struct HarnessesClient<'a> {
    client: &'a Everruns,
}

impl<'a> HarnessesClient<'a> {
    /// List the harness presets
    pub async fn list(&self) -> Result<ListResponse<Harness>> {
        self.client.get("/harnesses").await
    }

    /// Get a harness preset by name (e.g. `worker`)
    pub async fn get(&self, name: &str) -> Result<Harness> {
        self.client
            .get(&format!("/harnesses/{}", encode_path_segment(name)))
            .await
    }
}

/// Client for model operations
pub struct ModelsClient<'a> {
    client: &'a Everruns,
}

impl<'a> ModelsClient<'a> {
    /// List all available models
    pub async fn list(&self) -> Result<ListResponse<ModelWithProvider>> {
        self.client.get("/models").await
    }

    /// Get a specific model by ID
    pub async fn get(&self, id: &str) -> Result<ModelWithProvider> {
        self.client.get(&format!("/models/{}", id)).await
    }
}

/// Client for workspace operations
pub struct WorkspacesClient<'a> {
    client: &'a Everruns,
}

impl<'a> WorkspacesClient<'a> {
    /// List workspaces.
    pub async fn list(&self) -> Result<ListResponse<Workspace>> {
        self.client.get("/workspaces").await
    }

    /// List workspaces with search and archived filtering.
    pub async fn list_with_options(
        &self,
        search: Option<&str>,
        include_archived: Option<bool>,
    ) -> Result<ListResponse<Workspace>> {
        let mut url = self.client.url("/workspaces");
        if let Some(search) = search {
            url.query_pairs_mut().append_pair("search", search);
        }
        if let Some(include_archived) = include_archived {
            url.query_pairs_mut()
                .append_pair("include_archived", &include_archived.to_string());
        }
        self.client.get_url(url).await
    }

    /// Get a workspace by ID.
    pub async fn get(&self, workspace_id: &str) -> Result<Workspace> {
        self.client
            .get(&format!("/workspaces/{}", workspace_id))
            .await
    }

    /// Update a workspace.
    pub async fn update(
        &self,
        workspace_id: &str,
        req: UpdateWorkspaceRequest,
    ) -> Result<Workspace> {
        self.client
            .patch(&format!("/workspaces/{}", workspace_id), &req)
            .await
    }

    /// Archive a workspace.
    pub async fn delete(&self, workspace_id: &str) -> Result<()> {
        self.client
            .delete(&format!("/workspaces/{}", workspace_id))
            .await
    }
}

/// Client for workspace filesystem operations
pub struct WorkspaceFilesClient<'a> {
    client: &'a Everruns,
}

impl<'a> WorkspaceFilesClient<'a> {
    /// List files in a directory
    pub async fn list(
        &self,
        workspace_id: &str,
        path: Option<&str>,
        recursive: Option<bool>,
    ) -> Result<ListResponse<FileInfo>> {
        let api_path = match path {
            Some(p) => format!(
                "/workspaces/{}/fs/{}",
                workspace_id,
                p.trim_start_matches('/')
            ),
            None => format!("/workspaces/{}/fs", workspace_id),
        };
        let mut url = self.client.url(&api_path);
        if let Some(true) = recursive {
            url.query_pairs_mut().append_pair("recursive", "true");
        }
        self.client.get_url(url).await
    }

    /// Read a file's content
    pub async fn read(&self, workspace_id: &str, path: &str) -> Result<SessionFile> {
        self.client
            .get(&format!(
                "/workspaces/{}/fs/{}",
                workspace_id,
                path.trim_start_matches('/')
            ))
            .await
    }

    /// Create a file
    pub async fn create(
        &self,
        workspace_id: &str,
        path: &str,
        content: &str,
        encoding: Option<&str>,
    ) -> Result<SessionFile> {
        let mut req = CreateFileRequest::file(content);
        if let Some(enc) = encoding {
            req = req.encoding(enc);
        }
        self.client
            .post(
                &format!(
                    "/workspaces/{}/fs/{}",
                    workspace_id,
                    path.trim_start_matches('/')
                ),
                &req,
            )
            .await
    }

    /// Create a file with full options
    pub async fn create_with_options(
        &self,
        workspace_id: &str,
        path: &str,
        req: CreateFileRequest,
    ) -> Result<SessionFile> {
        self.client
            .post(
                &format!(
                    "/workspaces/{}/fs/{}",
                    workspace_id,
                    path.trim_start_matches('/')
                ),
                &req,
            )
            .await
    }

    /// Create a directory
    pub async fn create_dir(&self, workspace_id: &str, path: &str) -> Result<SessionFile> {
        self.create_with_options(workspace_id, path, CreateFileRequest::directory())
            .await
    }

    /// Update a file's content
    pub async fn update(
        &self,
        workspace_id: &str,
        path: &str,
        content: &str,
        encoding: Option<&str>,
    ) -> Result<SessionFile> {
        let mut req = UpdateFileRequest::content(content);
        if let Some(enc) = encoding {
            req = req.encoding(enc);
        }
        self.client
            .put(
                &format!(
                    "/workspaces/{}/fs/{}",
                    workspace_id,
                    path.trim_start_matches('/')
                ),
                &req,
            )
            .await
    }

    /// Update a file with full options
    pub async fn update_with_options(
        &self,
        workspace_id: &str,
        path: &str,
        req: UpdateFileRequest,
    ) -> Result<SessionFile> {
        self.client
            .put(
                &format!(
                    "/workspaces/{}/fs/{}",
                    workspace_id,
                    path.trim_start_matches('/')
                ),
                &req,
            )
            .await
    }

    /// Delete a file or directory
    pub async fn delete(
        &self,
        workspace_id: &str,
        path: &str,
        recursive: Option<bool>,
    ) -> Result<DeleteResponse> {
        let mut url = self.client.url(&format!(
            "/workspaces/{}/fs/{}",
            workspace_id,
            path.trim_start_matches('/')
        ));
        if let Some(true) = recursive {
            url.query_pairs_mut().append_pair("recursive", "true");
        }
        self.client.delete_url(url).await
    }

    /// Move/rename a file
    pub async fn move_file(
        &self,
        workspace_id: &str,
        src_path: &str,
        dst_path: &str,
    ) -> Result<SessionFile> {
        let req = MoveFileRequest::new(src_path, dst_path);
        self.client
            .post(&format!("/workspaces/{}/fs/_/move", workspace_id), &req)
            .await
    }

    /// Copy a file
    pub async fn copy_file(
        &self,
        workspace_id: &str,
        src_path: &str,
        dst_path: &str,
    ) -> Result<SessionFile> {
        let req = CopyFileRequest::new(src_path, dst_path);
        self.client
            .post(&format!("/workspaces/{}/fs/_/copy", workspace_id), &req)
            .await
    }

    /// Search files with regex
    pub async fn grep(
        &self,
        workspace_id: &str,
        pattern: &str,
        path_pattern: Option<&str>,
    ) -> Result<ListResponse<GrepResult>> {
        let mut req = GrepRequest::new(pattern);
        if let Some(pp) = path_pattern {
            req = req.path_pattern(pp);
        }
        self.client
            .post(&format!("/workspaces/{}/fs/_/grep", workspace_id), &req)
            .await
    }

    /// Get file or directory stat
    pub async fn stat(&self, workspace_id: &str, path: &str) -> Result<FileStat> {
        let req = StatRequest::new(path);
        self.client
            .post(&format!("/workspaces/{}/fs/_/stat", workspace_id), &req)
            .await
    }
}

/// Which permissions [`PermissionsClient::list`] returns. The default lists every
/// permission in force that the caller may see.
#[derive(Debug, Clone, Default)]
pub struct ListPermissionsOptions {
    /// Only what this agent holds.
    pub agent_id: Option<String>,
    /// Only what was given in this session.
    pub session_id: Option<String>,
    /// Only what the caller gave.
    pub mine: bool,
    /// Also what was taken back.
    pub include_revoked: bool,
}

/// Client for the permissions people gave to agents.
///
/// An agent asks for a permission in a session; answer it with
/// [`AgentClient::allow_tool_call`](crate::AgentClient::allow_tool_call).
pub struct PermissionsClient<'a> {
    client: &'a Everruns,
}

impl<'a> PermissionsClient<'a> {
    /// List the permissions agents hold, newest first.
    pub async fn list(&self, options: ListPermissionsOptions) -> Result<Vec<AgentPermissionGrant>> {
        let mut url = self.client.url("/permission-grants");
        // `query_pairs_mut` leaves a bare `?` behind when nothing is appended.
        let filters = [
            ("agent_id", options.agent_id),
            ("session_id", options.session_id),
            ("mine", options.mine.then(|| "true".to_string())),
            (
                "include_revoked",
                options.include_revoked.then(|| "true".to_string()),
            ),
        ];
        for (name, value) in filters {
            if let Some(value) = value {
                url.query_pairs_mut().append_pair(name, &value);
            }
        }
        self.client.get_url(url).await
    }

    /// Take a permission back. The agent has to ask again from its next action on.
    pub async fn revoke(&self, grant_id: &str) -> Result<()> {
        self.client
            .delete(&format!("/permission-grants/{}", grant_id))
            .await
    }
}

/// Client for memory operations
pub struct MemoriesClient<'a> {
    client: &'a Everruns,
}

impl<'a> MemoriesClient<'a> {
    /// List memories.
    pub async fn list(&self) -> Result<ListResponse<Memory>> {
        self.client.get("/memories").await
    }

    /// List memories with search and archived filtering.
    pub async fn list_with_options(
        &self,
        search: Option<&str>,
        include_archived: Option<bool>,
    ) -> Result<ListResponse<Memory>> {
        let mut url = self.client.url("/memories");
        if let Some(search) = search {
            url.query_pairs_mut().append_pair("search", search);
        }
        if let Some(include_archived) = include_archived {
            url.query_pairs_mut()
                .append_pair("include_archived", &include_archived.to_string());
        }
        self.client.get_url(url).await
    }

    /// Create a memory.
    pub async fn create(&self, req: CreateMemoryRequest) -> Result<Memory> {
        self.client.post("/memories", &req).await
    }

    /// Get a memory by ID.
    pub async fn get(&self, memory_id: &str) -> Result<Memory> {
        self.client.get(&format!("/memories/{}", memory_id)).await
    }

    /// Update a memory.
    pub async fn update(&self, memory_id: &str, req: UpdateMemoryRequest) -> Result<Memory> {
        self.client
            .patch(&format!("/memories/{}", memory_id), &req)
            .await
    }

    /// Archive a memory.
    pub async fn delete(&self, memory_id: &str) -> Result<()> {
        self.client
            .delete(&format!("/memories/{}", memory_id))
            .await
    }

    /// Trigger memory sync now.
    pub async fn sync(&self, memory_id: &str) -> Result<Memory> {
        self.client
            .post::<Memory, _>(&format!("/memories/{}/sync", memory_id), &())
            .await
    }

    /// List memory files at the root.
    pub async fn list_files(&self, memory_id: &str) -> Result<ListResponse<MemoryFileInfo>> {
        self.client
            .get(&format!("/memories/{}/fs", memory_id))
            .await
    }

    /// Read a memory file.
    pub async fn read_file(&self, memory_id: &str, path: &str) -> Result<MemoryFile> {
        self.client
            .get(&format!(
                "/memories/{}/fs/{}",
                memory_id,
                path.trim_start_matches('/')
            ))
            .await
    }

    /// Download a memory file as text.
    pub async fn download_file(&self, memory_id: &str, path: &str) -> Result<String> {
        self.client
            .get_text(&format!(
                "/memories/{}/fs/_/download/{}",
                memory_id,
                path.trim_start_matches('/')
            ))
            .await
    }

    /// Create a memory file.
    pub async fn create_file(
        &self,
        memory_id: &str,
        path: &str,
        content: &str,
        encoding: Option<&str>,
    ) -> Result<MemoryFileInfo> {
        let mut req = CreateMemoryFileRequest::file(content);
        if let Some(encoding) = encoding {
            req = req.encoding(encoding);
        }
        self.client
            .post(
                &format!(
                    "/memories/{}/fs/{}",
                    memory_id,
                    path.trim_start_matches('/')
                ),
                &req,
            )
            .await
    }

    /// Create a memory directory.
    pub async fn create_dir(&self, memory_id: &str, path: &str) -> Result<MemoryFileInfo> {
        self.client
            .post(
                &format!(
                    "/memories/{}/fs/{}",
                    memory_id,
                    path.trim_start_matches('/')
                ),
                &CreateMemoryFileRequest::directory(),
            )
            .await
    }

    /// Update a memory file.
    pub async fn update_file(
        &self,
        memory_id: &str,
        path: &str,
        content: &str,
        encoding: Option<&str>,
    ) -> Result<MemoryFile> {
        let mut req = UpdateMemoryFileRequest::content(content);
        if let Some(encoding) = encoding {
            req = req.encoding(encoding);
        }
        self.client
            .put(
                &format!(
                    "/memories/{}/fs/{}",
                    memory_id,
                    path.trim_start_matches('/')
                ),
                &req,
            )
            .await
    }

    /// Delete a memory file or directory.
    pub async fn delete_file(&self, memory_id: &str, path: &str) -> Result<()> {
        self.client
            .delete(&format!(
                "/memories/{}/fs/{}",
                memory_id,
                path.trim_start_matches('/')
            ))
            .await
    }

    /// Search memory files by regex.
    pub async fn grep_files(
        &self,
        memory_id: &str,
        pattern: &str,
        path_pattern: Option<&str>,
    ) -> Result<ListResponse<MemoryGrepResult>> {
        let mut req = GrepRequest::new(pattern);
        if let Some(path_pattern) = path_pattern {
            req = req.path_pattern(path_pattern);
        }
        self.client
            .post(&format!("/memories/{}/fs/_/grep", memory_id), &req)
            .await
    }

    /// Stat a memory file or directory.
    pub async fn stat_file(&self, memory_id: &str, path: &str) -> Result<MemoryFileInfo> {
        let req = StatRequest::new(path);
        self.client
            .post(&format!("/memories/{}/fs/_/stat", memory_id), &req)
            .await
    }
}

/// Client for budget operations
pub struct BudgetsClient<'a> {
    client: &'a Everruns,
}

impl<'a> BudgetsClient<'a> {
    /// Create a budget
    pub async fn create(&self, req: CreateBudgetRequest) -> Result<Budget> {
        self.client.post("/budgets", &req).await
    }

    /// List budgets, optionally filtered by subject
    pub async fn list(
        &self,
        subject_type: Option<&str>,
        subject_id: Option<&str>,
    ) -> Result<Vec<Budget>> {
        let mut url = self.client.url("/budgets");
        if let Some(st) = subject_type {
            url.query_pairs_mut().append_pair("subject_type", st);
        }
        if let Some(si) = subject_id {
            url.query_pairs_mut().append_pair("subject_id", si);
        }
        self.client.get_url(url).await
    }

    /// Get a budget by ID
    pub async fn get(&self, id: &str) -> Result<Budget> {
        self.client.get(&format!("/budgets/{}", id)).await
    }

    /// Update a budget
    pub async fn update(&self, id: &str, req: UpdateBudgetRequest) -> Result<Budget> {
        self.client.patch(&format!("/budgets/{}", id), &req).await
    }

    /// Delete (soft-delete) a budget
    pub async fn delete(&self, id: &str) -> Result<()> {
        self.client.delete(&format!("/budgets/{}", id)).await
    }

    /// Add credits to a budget
    pub async fn top_up(&self, id: &str, req: TopUpRequest) -> Result<Budget> {
        self.client
            .post(&format!("/budgets/{}/top-up", id), &req)
            .await
    }

    /// Get paginated ledger entries for a budget
    pub async fn ledger(
        &self,
        id: &str,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> Result<Vec<LedgerEntry>> {
        let mut url = self.client.url(&format!("/budgets/{}/ledger", id));
        if let Some(l) = limit {
            url.query_pairs_mut().append_pair("limit", &l.to_string());
        }
        if let Some(o) = offset {
            url.query_pairs_mut().append_pair("offset", &o.to_string());
        }
        self.client.get_url(url).await
    }

    /// Check budget status
    pub async fn check(&self, id: &str) -> Result<BudgetCheckResult> {
        self.client.get(&format!("/budgets/{}/check", id)).await
    }
}

/// Client for user connection operations
pub struct ConnectionsClient<'a> {
    client: &'a Everruns,
}

impl<'a> ConnectionsClient<'a> {
    /// Set an API key connection for a provider
    pub async fn set(&self, provider: &str, api_key: &str) -> Result<Connection> {
        let req = SetConnectionRequest::new(api_key);
        self.client
            .post(&format!("/user/connections/{}", provider), &req)
            .await
    }

    /// List all connections
    pub async fn list(&self) -> Result<ListResponse<Connection>> {
        self.client.get("/user/connections").await
    }

    /// Remove a connection
    pub async fn remove(&self, provider: &str) -> Result<()> {
        self.client
            .delete(&format!("/user/connections/{}", provider))
            .await
    }
}

impl std::fmt::Debug for Everruns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Everruns")
            .field("base_url", &self.base_url.as_str())
            .field("api_key", &self.api_key)
            .field(
                "org_id",
                &self.org_id.as_ref().and_then(|v| v.to_str().ok()),
            )
            .field(
                "change_reason",
                &self.change_reason.as_ref().and_then(|v| v.to_str().ok()),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_client() -> Everruns {
        Everruns::with_base_url("test_key", "https://api.example.com").unwrap()
    }

    #[test]
    fn test_change_reason_is_percent_encoded() {
        assert_eq!(
            encode_change_reason("make it kid friendly ✓"),
            "make%20it%20kid%20friendly%20%E2%9C%93"
        );
        assert_eq!(encode_change_reason("a+b/c?d=e&f"), "a%2Bb%2Fc%3Fd%3De%26f");
        assert_eq!(encode_change_reason("line\nnext"), "line%0Anext");
        assert_eq!(encode_change_reason("Az09-_.~"), "Az09-_.~");
    }

    #[test]
    fn test_with_reason_sets_header_without_touching_original() {
        let client = test_client();
        let scoped = client.with_reason("  rotate key  ");
        assert_eq!(
            scoped.auth_headers().get(CHANGE_REASON_HEADER).unwrap(),
            "rotate%20key"
        );
        assert!(client.auth_headers().get(CHANGE_REASON_HEADER).is_none());
    }

    #[test]
    fn test_blank_reason_sends_no_header() {
        let client = test_client().with_reason("first").with_reason("   ");
        assert!(client.auth_headers().get(CHANGE_REASON_HEADER).is_none());
    }

    #[test]
    fn test_default_base_url_is_everruns_cloud() {
        let client = Everruns::builder().api_key("test_key").build().unwrap();
        assert_eq!(
            client.url("/agents").as_str(),
            "http://localhost:9300/api/v1/platform/agents"
        );
    }

    #[test]
    fn test_sse_url_no_params() {
        let client = test_client();
        let url = client.sse_url("session_123", None, &[], &[]);
        assert_eq!(
            url.as_str(),
            "https://api.example.com/v1/platform/sessions/session_123/sse"
        );
    }

    #[test]
    fn test_sse_auth_headers_include_org_id() {
        let client =
            Everruns::with_base_url_and_org_id("test_key", "https://api.example.com", "org_123")
                .unwrap();
        let headers = client.auth_headers();

        assert_eq!(headers["Authorization"], "test_key");
        assert_eq!(headers["X-Org-Id"], "org_123");
    }

    #[test]
    fn test_sse_url_with_since_id() {
        let client = test_client();
        let url = client.sse_url("session_123", Some("evt_001"), &[], &[]);
        assert_eq!(
            url.as_str(),
            "https://api.example.com/v1/platform/sessions/session_123/sse?since_id=evt_001"
        );
    }

    #[test]
    fn test_sse_url_exclude_expands_as_repeated_keys() {
        let client = test_client();
        let url = client.sse_url(
            "session_123",
            None,
            &[],
            &["output.message.delta", "reason.thinking.delta"],
        );
        let url_str = url.as_str();
        // Must use repeated keys: ?exclude=a&exclude=b
        // Not comma-separated: ?exclude=a,b
        assert!(
            url_str.contains("exclude=output.message.delta"),
            "URL missing first exclude: {}",
            url_str
        );
        assert!(
            url_str.contains("exclude=reason.thinking.delta"),
            "URL missing second exclude: {}",
            url_str
        );
        assert!(
            !url_str.contains(','),
            "URL must not use comma-separated excludes: {}",
            url_str
        );
        assert_eq!(
            url_str,
            "https://api.example.com/v1/platform/sessions/session_123/sse?exclude=output.message.delta&exclude=reason.thinking.delta"
        );
    }

    #[test]
    fn test_sse_url_single_exclude() {
        let client = test_client();
        let url = client.sse_url("session_123", None, &[], &["output.message.delta"]);
        assert_eq!(
            url.as_str(),
            "https://api.example.com/v1/platform/sessions/session_123/sse?exclude=output.message.delta"
        );
    }

    #[test]
    fn test_sse_url_combined_since_id_and_exclude() {
        let client = test_client();
        let url = client.sse_url(
            "session_123",
            Some("evt_001"),
            &[],
            &["output.message.delta", "reason.thinking.delta"],
        );
        assert_eq!(
            url.as_str(),
            "https://api.example.com/v1/platform/sessions/session_123/sse?since_id=evt_001&exclude=output.message.delta&exclude=reason.thinking.delta"
        );
    }

    #[test]
    fn test_sse_url_three_exclude_values() {
        let client = test_client();
        let url = client.sse_url(
            "session_123",
            None,
            &[],
            &[
                "output.message.delta",
                "reason.thinking.delta",
                "tool.started",
            ],
        );
        let url_str = url.as_str();
        assert_eq!(url_str.matches("exclude=").count(), 3);
    }

    #[test]
    fn test_sse_url_since_id_special_chars_encoded() {
        let client = test_client();
        let url = client.sse_url("session_123", Some("evt&id=1"), &[], &[]);
        let url_str = url.as_str();
        // URL should encode special characters
        assert!(!url_str.contains("evt&id=1"));
        assert!(url_str.contains("since_id=evt%26id%3D1"));
    }

    #[test]
    fn test_sse_url_with_types() {
        let client = test_client();
        let url = client.sse_url(
            "session_123",
            None,
            &["turn.started", "turn.completed"],
            &[],
        );
        assert_eq!(
            url.as_str(),
            "https://api.example.com/v1/platform/sessions/session_123/sse?types=turn.started&types=turn.completed"
        );
    }

    #[test]
    fn test_sse_url_with_types_and_exclude() {
        let client = test_client();
        let url = client.sse_url(
            "session_123",
            Some("evt_001"),
            &["turn.started"],
            &["output.message.delta"],
        );
        assert_eq!(
            url.as_str(),
            "https://api.example.com/v1/platform/sessions/session_123/sse?since_id=evt_001&types=turn.started&exclude=output.message.delta"
        );
    }
}
