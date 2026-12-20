use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::backend::Backend;
use rkdevtool_native::{
    CancellationToken, DeviceQuery, NativeError, NativeService, OperationRequest, TaskSnapshot,
    TaskState,
};
use rmcp::model::*;
use rmcp::schemars;
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};

const PLAN_TTL: Duration = Duration::from_secs(15 * 60);
const TASK_TTL_MS: u64 = 15 * 60 * 1000;

#[derive(Clone)]
struct PlanReference {
    device_id: String,
    ready: bool,
    created: Instant,
}
#[derive(Clone)]
struct TaskMetadata {
    created: String,
    updated: String,
    created_at: Instant,
    terminal_at: Option<Instant>,
    snapshot: TaskSnapshot,
}

/// The process owner explicitly enables device mutation and can restrict targets.
/// A plan identifies preflight input; it is not a grant of authorization.
#[derive(Debug, Clone)]
pub struct WritePolicy {
    enabled: bool,
    devices: HashSet<String>,
}
impl WritePolicy {
    pub fn new(enabled: bool, devices: impl IntoIterator<Item = String>) -> Self {
        Self {
            enabled,
            devices: devices.into_iter().collect(),
        }
    }
    fn device(&self, id: &str) -> Result<(), NativeError> {
        if id.is_empty() {
            return Err(NativeError::invalid("device_id must not be empty"));
        }
        if !self.devices.is_empty() && !self.devices.contains(id) {
            return Err(NativeError::new(
                "device_not_allowed",
                "Device is outside the server's configured scope",
            ));
        }
        Ok(())
    }
    fn mutation(&self, confirmed: bool) -> Result<(), NativeError> {
        if !self.enabled {
            return Err(NativeError::new(
                "write_disabled",
                "Restart the server with --allow-write to enable device mutation",
            ));
        }
        if !confirmed {
            return Err(NativeError::new(
                "confirmation_required",
                "The operation requires confirmed=true within the user's authorized scope",
            ));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct McpServer {
    service: Arc<dyn Backend>,
    policy: WritePolicy,
    tasks: Arc<Mutex<HashMap<String, TaskMetadata>>>,
    requests: Arc<Mutex<HashMap<String, String>>>,
    plans: Arc<Mutex<HashMap<String, PlanReference>>>,
}

impl McpServer {
    pub fn new(service: NativeService, policy: WritePolicy) -> Self {
        Self::with_backend(Arc::new(service), policy)
    }
    fn with_backend(service: Arc<dyn Backend>, policy: WritePolicy) -> Self {
        Self {
            service,
            policy,
            tasks: Arc::default(),
            requests: Arc::default(),
            plans: Arc::default(),
        }
    }
    /// JSON-RPC IDs are scoped to a transport session. Native tasks, plans and
    /// idempotency remain shared so an interrupted HTTP client can recover work.
    pub(crate) fn new_session(&self) -> Self {
        Self {
            requests: Arc::default(),
            ..self.clone()
        }
    }

    fn remember(&self, snapshot: &TaskSnapshot) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|id, metadata| {
            metadata.terminal_at.map_or_else(
                || self.service.get_task(id).is_ok(),
                |at| at.elapsed() < Duration::from_millis(TASK_TTL_MS),
            )
        });
        let now = chrono::Utc::now().to_rfc3339();
        let metadata = tasks
            .entry(snapshot.task_id.clone())
            .or_insert_with(|| TaskMetadata {
                created: now.clone(),
                updated: now.clone(),
                created_at: Instant::now(),
                terminal_at: None,
                snapshot: snapshot.clone(),
            });
        if metadata.snapshot.state != snapshot.state {
            metadata.updated = now;
        }
        if snapshot.state.is_terminal() && metadata.terminal_at.is_none() {
            metadata.terminal_at = Some(Instant::now());
        }
        metadata.snapshot = snapshot.clone();
    }

    fn retained_task(&self, id: &str) -> Result<TaskSnapshot, NativeError> {
        match self.service.get_task(id) {
            Ok(snapshot) => {
                self.remember(&snapshot);
                Ok(snapshot)
            }
            Err(error) => self
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .filter(|metadata| {
                    metadata.snapshot.state.is_terminal()
                        && metadata
                            .terminal_at
                            .is_some_and(|at| at.elapsed() < Duration::from_millis(TASK_TTL_MS))
                })
                .map(|metadata| metadata.snapshot.clone())
                .ok_or(error),
        }
    }

    fn task_result(&self, snapshot: TaskSnapshot) -> DetailedTask {
        self.remember(&snapshot);
        let metadata = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&snapshot.task_id)
            .cloned()
            .expect("remembered task");
        let payload = match snapshot.state {
            TaskState::Queued | TaskState::Running => TaskPayload::Working,
            TaskState::Cancelled => TaskPayload::Cancelled,
            TaskState::Completed | TaskState::Failed => {
                // Operational failures are a completed MCP tool result with isError.
                let result = snapshot_result(snapshot.clone());
                let result = serde_json::to_value(result)
                    .ok()
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                TaskPayload::Completed { result }
            }
        };
        let ttl = metadata
            .terminal_at
            .unwrap_or_else(Instant::now)
            .duration_since(metadata.created_at)
            .as_millis()
            .min(u64::MAX as u128) as u64
            + TASK_TTL_MS;
        DetailedTask::new(
            Task::new(
                snapshot.task_id,
                payload.status(),
                metadata.created,
                metadata.updated,
            )
            .with_ttl_ms(ttl)
            .with_poll_interval_ms(500),
            payload,
        )
    }

    async fn wait_operation(
        &self,
        task_id: &str,
        context: &RequestContext<RoleServer>,
        timeout: Option<Duration>,
        cancel_operation: bool,
    ) -> Result<TaskSnapshot, NativeError> {
        // Subscribe before reading status to avoid missing an immediate terminal event.
        let mut events = self.service.subscribe();
        let initial = self.retained_task(task_id)?;
        if initial.state.is_terminal() {
            return Ok(initial);
        }
        let progress_token = context.meta.get_progress_token();
        let mut sequence = 0u64;
        let deadline = tokio::time::sleep(timeout.unwrap_or(Duration::from_secs(24 * 60 * 60)));
        tokio::pin!(deadline);
        let wait = self.service.wait_task(task_id);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                result = &mut wait => return result,
                _ = context.ct.cancelled() => {
                    if cancel_operation { self.service.cancel_task(task_id)?; return self.service.wait_task(task_id).await; }
                    return self.retained_task(task_id);
                }
                _ = &mut deadline => return self.service.get_task(task_id),
                event = events.recv() => {
                    match event {
                        Ok(event) if event.task_id == task_id => {
                            sequence += 1;
                            if let Some(token) = progress_token.clone() {
                                let message = match event.progress {
                                    Some(p) => format!("{}{}: {}{}", p.stage,
                                        p.partition.map(|name| format!(" ({name})")).unwrap_or_default(), p.completed,
                                        p.total.map(|total| format!("/{total}")).unwrap_or_default()),
                                    None => event.message.unwrap_or_else(|| event.kind.clone()),
                                };
                                let notice = ProgressNotificationParam::new(token, sequence as f64).with_message(message);
                                // A slow subscriber must not stall the native USB task.
                                let _ = tokio::time::timeout(Duration::from_millis(250), context.peer.notify_progress(notice)).await;
                            }
                            if let Some(snapshot) = event.snapshot {
                                if snapshot.state.is_terminal() { return Ok(snapshot); }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let snapshot = self.service.get_task(task_id)?;
                            if snapshot.state.is_terminal() { return Ok(snapshot); }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return self.service.wait_task(task_id).await,
                        _ => {}
                    }
                }
            }
        }
    }

    async fn started_response(
        &self,
        snapshot: TaskSnapshot,
        background: bool,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, NativeError> {
        self.remember(&snapshot);
        if background {
            let server = self.clone();
            let id = snapshot.task_id.clone();
            // Preserve the eventual terminal result even if native's count-based
            // history is later pruned before the client polls its MCP task.
            tokio::spawn(async move {
                if let Ok(final_snapshot) = server.service.wait_task(&id).await {
                    server.remember(&final_snapshot);
                }
            });
            let supports_tasks = context
                .client_capabilities()
                .is_some_and(|c| c.supports_tasks());
            if supports_tasks {
                return Ok(CreateTaskResult::new(self.task_result(snapshot).task).into());
            }
            return Ok(CallToolResult::structured(
                json!({"operation": snapshot, "background": true,
                "tracking": "get_operation or watch_operation"}),
            )
            .into());
        }
        let key = format!("{:?}", context.id);
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), snapshot.task_id.clone());
        let _binding = RequestBinding {
            requests: self.requests.clone(),
            key,
        };
        if context.ct.is_cancelled() {
            self.service.cancel_task(&snapshot.task_id)?;
        }
        let result = self
            .wait_operation(&snapshot.task_id, context, None, true)
            .await;
        if let Ok(snapshot) = &result {
            self.remember(snapshot);
        }
        result.map(|snapshot| snapshot_result(snapshot).into())
    }

    async fn execute(
        &self,
        request: OperationRequest,
        confirmed: bool,
        background: bool,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, NativeError> {
        self.policy.device(request.device_id())?;
        if !request.is_read_only() {
            self.policy.mutation(confirmed)?;
        }
        let cancellation = RequestCancellation::new(context);
        let snapshot = self
            .service
            .start(request, cancellation.token.clone())
            .await?;
        self.started_response(snapshot, background, context).await
    }

    async fn dispatch(
        &self,
        name: &str,
        arguments: JsonObject,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let result: Result<CallToolResponse, NativeError> = match name {
            "list_devices" => {
                let _: Empty = parse(arguments)?;
                self.service.list_devices().await.map(|devices| {
                    let devices: Vec<_> = devices
                        .into_iter()
                        .filter(|d| self.policy.device(&d.id).is_ok())
                        .collect();
                    CallToolResult::structured(json!({"devices": devices})).into()
                })
            }
            "get_device_info" | "read_partitions" | "detect_secure_mode" => {
                let a: DeviceArgs = parse(arguments)?;
                let query = match name {
                    "read_partitions" => DeviceQuery::Partitions,
                    "detect_secure_mode" => DeviceQuery::SecureMode,
                    _ => DeviceQuery::Info,
                };
                self.execute(
                    OperationRequest::Query {
                        device_id: a.device_id,
                        query,
                    },
                    false,
                    false,
                    context,
                )
                .await
            }
            "inspect_firmware" => {
                let a: InspectArgs = parse(arguments)?;
                notify_step(context, 0.0, "Inspecting firmware").await;
                let result = self.service.inspect_firmware(&a.path).await;
                notify_step(context, 1.0, "Firmware inspection finished").await;
                result.map(|v| CallToolResult::structured(json!({"firmware": v})).into())
            }
            "prepare_flash" => {
                let a: PrepareArgs = parse(arguments)?;
                let request = a.request().map_err(protocol_error)?;
                match self.policy.device(request.device_id()) {
                    Err(error) => Err(error),
                    Ok(()) => self.service.prepare(request).await.map(|plan| {
                        let mut plans = self.plans.lock().unwrap_or_else(|e| e.into_inner());
                        plans.retain(|_, value| value.created.elapsed() < PLAN_TTL);
                        plans.insert(
                            plan.plan_id.clone(),
                            PlanReference {
                                device_id: plan.device_id.clone(),
                                ready: plan.summary.get("ready").and_then(Value::as_bool)
                                    == Some(true),
                                created: Instant::now(),
                            },
                        );
                        CallToolResult::structured(json!({"plan": plan})).into()
                    }),
                }
            }
            "flash_image" => {
                let a: ExecuteArgs = parse(arguments)?;
                match self.policy.mutation(a.confirmed) {
                    Err(error) => Err(error),
                    Ok(()) => {
                        let device = self
                            .plans
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&a.plan_id)
                            .cloned();
                        match device {
                            None => Err(NativeError::new("plan_not_found", "Create a plan with prepare_flash in this server before execution")),
                            Some(plan) if !plan.ready || plan.created.elapsed() >= PLAN_TTL => Err(NativeError::new("plan_not_ready", "Download RAM Loader or select storage as requested, then prepare a fresh ready plan")),
                            Some(plan) => match self.policy.device(&plan.device_id) {
                                Err(error) => Err(error),
                                Ok(()) => {
                                    let cancellation = RequestCancellation::new(context);
                                    match self.service.start_plan(&a.plan_id, a.idempotency_key, cancellation.token.clone()).await {
                                    Err(error) => Err(error),
                                    Ok(snapshot) => self.started_response(snapshot, a.background, context).await,
                                    }
                                },
                            },
                        }
                    }
                }
            }
            "download_loader" => {
                let a: LoaderArgs = parse(arguments)?;
                self.execute(
                    OperationRequest::DownloadLoader {
                        device_id: a.device_id,
                        path: a.path,
                    },
                    a.confirmed,
                    a.background,
                    context,
                )
                .await
            }
            "switch_storage" => {
                let a: SwitchStorageArgs = parse(arguments)?;
                self.execute(
                    OperationRequest::SwitchStorage {
                        device_id: a.device_id,
                        storage: a.storage,
                    },
                    a.confirmed,
                    false,
                    context,
                )
                .await
            }
            "erase_device" => {
                let a: EraseArgs = parse(arguments)?;
                self.execute(
                    OperationRequest::Erase {
                        device_id: a.device_id,
                        partition: a.partition,
                        start: a.start,
                        count: a.count,
                        all: a.all,
                    },
                    a.confirmed,
                    a.background,
                    context,
                )
                .await
            }
            "export_image" => {
                let a: ExportArgs = parse(arguments)?;
                // Export writes a host file, so it requires the explicit write policy too.
                match self.policy.mutation(a.confirmed) {
                    Err(error) => Err(error),
                    Ok(()) => {
                        self.execute(
                            OperationRequest::Export {
                                device_id: a.device_id,
                                path: a.path,
                                start: a.start,
                                count: a.count,
                            },
                            a.confirmed,
                            a.background,
                            context,
                        )
                        .await
                    }
                }
            }
            "clear_serial" | "switch_usb3" => {
                let a: MaintenanceArgs = parse(arguments)?;
                let request = if name == "clear_serial" {
                    OperationRequest::ClearSerial {
                        device_id: a.device_id,
                    }
                } else {
                    OperationRequest::SwitchUsb3 {
                        device_id: a.device_id,
                    }
                };
                self.execute(request, a.confirmed, a.background, context)
                    .await
            }
            "export_serial_log" => {
                let a: SerialLogArgs = parse(arguments)?;
                // Reading the device log still creates a host file.
                match self.policy.mutation(a.confirmed) {
                    Err(error) => Err(error),
                    Ok(()) => {
                        self.execute(
                            OperationRequest::ExportSerialLog {
                                device_id: a.device_id,
                                path: a.path,
                            },
                            a.confirmed,
                            a.background,
                            context,
                        )
                        .await
                    }
                }
            }
            "reboot_device" | "enter_maskrom" => {
                let a: ControlArgs = parse(arguments)?;
                self.execute(
                    OperationRequest::Reboot {
                        device_id: a.device_id,
                        maskrom: name == "enter_maskrom",
                    },
                    a.confirmed,
                    false,
                    context,
                )
                .await
            }
            "get_operation" => {
                let a: TaskArgs = parse(arguments)?;
                self.retained_task(&a.task_id).and_then(|snapshot| {
                    self.policy.device(&snapshot.device_id)?;
                    Ok(CallToolResult::structured(json!({"operation": snapshot})).into())
                })
            }
            "watch_operation" => {
                let a: WatchArgs = parse(arguments)?;
                match self
                    .retained_task(&a.task_id)
                    .and_then(|snapshot| self.policy.device(&snapshot.device_id))
                {
                    Err(error) => Err(error),
                    Ok(()) => self
                        .wait_operation(
                            &a.task_id,
                            context,
                            Some(Duration::from_millis(a.timeout_ms.clamp(1, 300_000))),
                            false,
                        )
                        .await
                        .map(|snapshot| {
                            CallToolResult::structured(json!({"operation": snapshot})).into()
                        }),
                }
            }
            "cancel_operation" => {
                let a: CancelArgs = parse(arguments)?;
                match self.policy.mutation(a.confirmed) {
                    Err(error) => Err(error),
                    Ok(()) => self.retained_task(&a.task_id).and_then(|snapshot| {
                        self.policy.device(&snapshot.device_id)?;
                        self.service.cancel_task(&a.task_id).map(|snapshot| {
                            CallToolResult::structured(json!({"operation": snapshot})).into()
                        })
                    }),
                }
            }
            _ => {
                return Err(McpError::invalid_params(
                    format!("Unknown tool {name}"),
                    None,
                ))
            }
        };
        Ok(result.unwrap_or_else(|error| {
            CallToolResult::structured_error(json!({"error": error})).into()
        }))
    }
}

struct RequestBinding {
    requests: Arc<Mutex<HashMap<String, String>>>,
    key: String,
}
impl Drop for RequestBinding {
    fn drop(&mut self) {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

struct RequestCancellation {
    token: CancellationToken,
    watcher: tokio::task::JoinHandle<()>,
}
impl RequestCancellation {
    fn new(context: &RequestContext<RoleServer>) -> Self {
        let token = CancellationToken::default();
        if context.ct.is_cancelled() {
            token.cancel();
        }
        let linked = token.clone();
        let cancelled = context.ct.clone();
        let watcher = tokio::spawn(async move {
            cancelled.cancelled().await;
            linked.cancel();
        });
        Self { token, watcher }
    }
}
impl Drop for RequestCancellation {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tasks().build())
            .with_server_info(Implementation::new("rkdevtool", env!("CARGO_PKG_VERSION")))
            .with_instructions("Inspect and prepare before flashing. Device IDs are server-host IDs. RAM Loader download mutates a device. Writes require the server's --allow-write policy and confirmed=true. A plan is not permission. Default calls stream progress until completion; background calls support standard Tasks when negotiated, or get_operation/watch_operation otherwise. Query an existing task after a timeout; never resubmit a write blindly.")
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let mut result = ListToolsResult::default();
        result.tools.extend(tools());
        Ok(result)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        self.dispatch(
            &request.name,
            request.arguments.unwrap_or_default(),
            &context,
        )
        .await
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, McpError> {
        let snapshot = self
            .retained_task(&request.task_id)
            .map_err(protocol_error)?;
        self.policy
            .device(&snapshot.device_id)
            .map_err(protocol_error)?;
        Ok(GetTaskResult::new(self.task_result(snapshot)))
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        // This cancels an already authorized operation and introduces no new target.
        let snapshot = self
            .retained_task(&request.task_id)
            .map_err(protocol_error)?;
        self.policy
            .device(&snapshot.device_id)
            .map_err(protocol_error)?;
        self.service
            .cancel_task(&request.task_id)
            .map_err(protocol_error)?;
        Ok(())
    }

    async fn on_cancelled(
        &self,
        notification: CancelledNotificationParam,
        _context: NotificationContext<RoleServer>,
    ) {
        let task = notification.request_id.and_then(|id| {
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&format!("{id:?}"))
                .cloned()
        });
        if let Some(task) = task {
            let _ = self.service.cancel_task(&task);
        }
    }
}

fn snapshot_result(snapshot: TaskSnapshot) -> CallToolResult {
    match snapshot.state {
        TaskState::Completed => CallToolResult::structured(json!({"operation": snapshot})),
        TaskState::Failed | TaskState::Cancelled => {
            CallToolResult::structured_error(json!({"operation": snapshot}))
        }
        _ => CallToolResult::structured(json!({"operation": snapshot})),
    }
}
fn protocol_error(error: NativeError) -> McpError {
    McpError::invalid_params(error.message, Some(json!({"code": error.code})))
}
fn parse<T: DeserializeOwned>(arguments: JsonObject) -> Result<T, McpError> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|e| McpError::invalid_params(e.to_string(), None))
}
async fn notify_step(context: &RequestContext<RoleServer>, value: f64, message: &str) {
    if let Some(token) = context.meta.get_progress_token() {
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            context.peer.notify_progress(
                ProgressNotificationParam::new(token, value)
                    .with_total(1.0)
                    .with_message(message),
            ),
        )
        .await;
    }
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeviceArgs {
    device_id: String,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectArgs {
    path: PathBuf,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PrepareArgs {
    device_id: String,
    path: PathBuf,
    /// firmware upgrades RKFW/RKAF or the selected medium's SSFW member. In image
    /// mode, partition=parameter installs a partition table; an address writes raw data.
    #[serde(default)]
    mode: FlashMode,
    partition: Option<String>,
    address: Option<u64>,
    storage: Option<String>,
    #[serde(default)]
    no_reboot: bool,
    #[serde(default)]
    verify: bool,
}
#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum FlashMode {
    #[default]
    Firmware,
    Image,
}
impl PrepareArgs {
    fn request(self) -> Result<OperationRequest, NativeError> {
        if matches!(self.mode, FlashMode::Image) {
            Ok(OperationRequest::WriteImage {
                device_id: self.device_id,
                path: self.path,
                partition: self.partition,
                address: self.address,
                storage: self.storage,
                no_reboot: self.no_reboot,
                verify: self.verify,
            })
        } else {
            if self.partition.is_some() || self.address.is_some() || self.storage.is_some() {
                return Err(NativeError::invalid("partition, address and storage require mode=image; use switch_storage before preparing a firmware package"));
            }
            Ok(OperationRequest::Upgrade {
                device_id: self.device_id,
                path: self.path,
                no_reboot: self.no_reboot,
                verify: self.verify,
            })
        }
    }
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExecuteArgs {
    plan_id: String,
    #[serde(default)]
    confirmed: bool,
    idempotency_key: Option<String>,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoaderArgs {
    device_id: String,
    path: PathBuf,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct EraseArgs {
    device_id: String,
    partition: Option<String>,
    start: Option<u64>,
    count: Option<u64>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    device_id: String,
    path: PathBuf,
    #[serde(default)]
    start: u64,
    count: Option<u64>,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ControlArgs {
    device_id: String,
    #[serde(default)]
    confirmed: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MaintenanceArgs {
    device_id: String,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SerialLogArgs {
    device_id: String,
    /// New file on the MCP server host; existing files are not overwritten.
    path: PathBuf,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SwitchStorageArgs {
    device_id: String,
    storage: String,
    #[serde(default)]
    confirmed: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskArgs {
    task_id: String,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CancelArgs {
    task_id: String,
    #[serde(default)]
    confirmed: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct WatchArgs {
    task_id: String,
    #[serde(default = "watch_timeout")]
    timeout_ms: u64,
}
fn watch_timeout() -> u64 {
    30_000
}

fn tool<T: rmcp::schemars::JsonSchema>(
    name: &'static str,
    description: &'static str,
    read_only: bool,
) -> Tool {
    let schema = rmcp::schemars::schema_for!(T).to_value();
    Tool::new(
        name,
        description,
        Arc::new(schema.as_object().cloned().unwrap_or_default()),
    )
    .with_annotations(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(!read_only)
            .idempotent(read_only)
            .open_world(false),
    )
}
fn tools() -> Vec<Tool> {
    vec![
        tool::<Empty>("list_devices", "List RockUSB devices on the server host within the configured device scope.", true),
        tool::<DeviceArgs>("get_device_info", "Read chip, flash, storage and capability information for an exact device ID.", true),
        tool::<DeviceArgs>("read_partitions", "Read GPT, Rockchip parameter or U-Boot environment partitions without writing the device.", true),
        tool::<DeviceArgs>("detect_secure_mode", "Read secure boot mode on a supported Maskrom device without changing eFuses.", true),
        tool::<InspectArgs>("inspect_firmware", "Inspect a server-local firmware file without opening USB. Supports progress notifications.", true),
        tool::<PrepareArgs>("prepare_flash", "Read-only preflight of a firmware package or image. Returns a content-bound plan. Maskrom may return needs_loader; no Loader is downloaded by preflight.", true),
        tool::<ExecuteArgs>("flash_image", "Execute a prepared plan within authorized scope. Requires --allow-write and confirmed=true. Use a stable idempotency_key and query the original task after any timeout.", false),
        tool::<LoaderArgs>("download_loader", "Download a matching RAM Loader from a local binary, RKFW/RKAF or an SSFW package with a common Loader. This mutates the device without persisting IDBlock or rebooting it.", false),
        tool::<SwitchStorageArgs>("switch_storage", "Select storage explicitly before preparing an operation for another medium. Requires write policy and confirmation.", false),
        tool::<EraseArgs>("erase_device", "Erase exactly one named partition, sector range, or the whole device. Explicit confirmation is required.", false),
        tool::<ExportArgs>("export_image", "Export sectors to a server-local file. Does not change the device but writes the destination file; confirmation is required.", false),
        tool::<MaintenanceArgs>("clear_serial", "Clear the selected device's stored serial number. Requires write policy and confirmation. Does not erase partitions or reboot.", false),
        tool::<SerialLogArgs>("export_serial_log", "Export the selected device's serial console log to a new server-local file. Writes the destination file; write policy and confirmation are required.", false),
        tool::<MaintenanceArgs>("switch_usb3", "Request USB3 operation on a supported RockUSB device. The USB identity may disconnect; requires write policy and confirmation.", false),
        tool::<ControlArgs>("reboot_device", "Reboot the selected device after its operation has completed.", false),
        tool::<ControlArgs>("enter_maskrom", "Explicitly reboot the selected device into Maskrom mode.", false),
        tool::<TaskArgs>("get_operation", "Get a retained native operation's state, progress, result and error; does not resubmit it.", true),
        tool::<WatchArgs>("watch_operation", "Stream progress for an existing operation until terminal state or timeout_ms (max 300000). Supply progressToken metadata to receive standard progress notifications.", true),
        tool::<CancelArgs>("cancel_operation", "Request cooperative cancellation of an existing operation at a supported boundary. Inspect its eventual state.", false),
    ]
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mutation_policy_is_enforced_separately_from_plan_ids() {
        let disabled = WritePolicy::new(false, Vec::new());
        assert_eq!(disabled.mutation(true).unwrap_err().code, "write_disabled");
        let scoped = WritePolicy::new(true, ["board-a".into()]);
        assert!(scoped.device("board-a").is_ok());
        assert!(scoped.device("board-b").is_err());
        assert_eq!(
            scoped.mutation(false).unwrap_err().code,
            "confirmation_required"
        );
        assert!(scoped.mutation(true).is_ok());
    }
    #[test]
    fn tool_schemas_describe_read_only_and_mutating_capabilities() {
        let tools = tools();
        assert_eq!(tools.len(), 19);
        for name in [
            "list_devices",
            "inspect_firmware",
            "prepare_flash",
            "watch_operation",
            "detect_secure_mode",
        ] {
            assert_eq!(
                tools
                    .iter()
                    .find(|t| t.name == name)
                    .unwrap()
                    .annotations
                    .as_ref()
                    .unwrap()
                    .read_only_hint,
                Some(true)
            );
        }
        for name in [
            "flash_image",
            "erase_device",
            "download_loader",
            "reboot_device",
            "clear_serial",
            "export_serial_log",
            "switch_usb3",
        ] {
            assert_eq!(
                tools
                    .iter()
                    .find(|t| t.name == name)
                    .unwrap()
                    .annotations
                    .as_ref()
                    .unwrap()
                    .destructive_hint,
                Some(true)
            );
        }
    }
}
