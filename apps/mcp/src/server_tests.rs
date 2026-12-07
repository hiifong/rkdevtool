use super::*;
use rkdevtool_native::{DeviceDescriptor, PreparedOperation, TaskEvent, TaskProgress};
use rmcp::service::{RoleClient, RunningService};
use rmcp::{ClientHandler, ServiceExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::{broadcast, watch, Notify, Semaphore};

struct FakeTask {
    state: watch::Sender<TaskSnapshot>,
    cancellation: CancellationToken,
}
struct FakeBackend {
    tasks: Arc<Mutex<HashMap<String, FakeTask>>>,
    keys: Mutex<HashMap<String, String>>,
    events: broadcast::Sender<TaskEvent>,
    steps: Arc<Semaphore>,
    start_gate: Semaphore,
    start_entered: Notify,
    ready: AtomicBool,
    starts: AtomicUsize,
    writes: Arc<AtomicUsize>,
    requests: Mutex<Vec<Value>>,
}
impl FakeBackend {
    fn new() -> Arc<Self> {
        let (events, _) = broadcast::channel(32);
        Arc::new(Self {
            tasks: Arc::default(),
            keys: Mutex::default(),
            events,
            steps: Arc::new(Semaphore::new(0)),
            start_gate: Semaphore::new(100),
            start_entered: Notify::new(),
            ready: AtomicBool::new(true),
            starts: AtomicUsize::new(0),
            writes: Arc::default(),
            requests: Mutex::default(),
        })
    }
    async fn launch(
        &self,
        request: OperationRequest,
        cancellation: CancellationToken,
    ) -> rkdevtool_native::Result<TaskSnapshot> {
        self.start_entered.notify_one();
        self.start_gate.acquire().await.unwrap().forget();
        if cancellation.is_cancelled() {
            return Err(NativeError::new("cancelled", "Cancelled before launch"));
        }
        self.requests
            .lock()
            .unwrap()
            .push(serde_json::to_value(&request).unwrap());
        let id = format!("fake-{}", self.starts.fetch_add(1, Ordering::SeqCst));
        let snapshot = TaskSnapshot {
            task_id: id.clone(),
            device_id: request.device_id().into(),
            state: TaskState::Running,
            progress: None,
            result: None,
            error: None,
        };
        let (state, _) = watch::channel(snapshot.clone());
        self.tasks.lock().unwrap().insert(
            id.clone(),
            FakeTask {
                state: state.clone(),
                cancellation: cancellation.clone(),
            },
        );
        let steps = self.steps.clone();
        let events = self.events.clone();
        let writes = self.writes.clone();
        tokio::spawn(async move {
            for sequence in 1..=3 {
                steps.acquire().await.unwrap().forget();
                let mut snapshot = state.borrow().clone();
                if cancellation.is_cancelled() {
                    snapshot.state = TaskState::Cancelled;
                    snapshot.error = Some(NativeError::new("cancelled", "Operation cancelled"));
                } else {
                    writes.fetch_add(1, Ordering::SeqCst);
                    snapshot.progress = Some(TaskProgress {
                        stage: "write_image".into(),
                        completed: sequence * 512,
                        total: Some(1536),
                        partition: Some("boot".into()),
                    });
                    if sequence == 3 {
                        snapshot.state = TaskState::Completed;
                        snapshot.result = Some(json!({"written":true}));
                    }
                }
                state.send_replace(snapshot.clone());
                let terminal = snapshot.state.is_terminal();
                let _ = events.send(TaskEvent {
                    task_id: id.clone(),
                    sequence,
                    kind: if terminal { "finished" } else { "progress" }.into(),
                    progress: snapshot.progress.clone(),
                    message: Some("Writing boot".into()),
                    snapshot: Some(snapshot),
                });
                if terminal {
                    break;
                }
            }
        });
        Ok(snapshot)
    }
}
#[async_trait::async_trait]
impl Backend for FakeBackend {
    async fn list_devices(&self) -> rkdevtool_native::Result<Vec<DeviceDescriptor>> {
        Ok(vec![DeviceDescriptor {
            id: "board".into(),
            mode: "Loader".into(),
            label: "board".into(),
        }])
    }
    async fn inspect_firmware(&self, _path: &Path) -> rkdevtool_native::Result<Value> {
        Ok(json!({"info":{}}))
    }
    async fn prepare(
        &self,
        request: OperationRequest,
    ) -> rkdevtool_native::Result<PreparedOperation> {
        Ok(PreparedOperation {
            plan_id: "plan".into(),
            device_id: request.device_id().into(),
            needs_loader: !self.ready.load(Ordering::SeqCst),
            summary: json!({"ready":self.ready.load(Ordering::SeqCst)}),
        })
    }
    async fn start(
        &self,
        request: OperationRequest,
        cancellation: CancellationToken,
    ) -> rkdevtool_native::Result<TaskSnapshot> {
        self.launch(request, cancellation).await
    }
    async fn start_plan(
        &self,
        _plan: &str,
        key: Option<String>,
        cancellation: CancellationToken,
    ) -> rkdevtool_native::Result<TaskSnapshot> {
        if let Some(id) = key
            .as_ref()
            .and_then(|key| self.keys.lock().unwrap().get(key).cloned())
        {
            return self.get_task(&id);
        }
        let result = self
            .launch(
                OperationRequest::DownloadLoader {
                    device_id: "board".into(),
                    path: "fake.bin".into(),
                },
                cancellation,
            )
            .await?;
        if let Some(key) = key {
            self.keys
                .lock()
                .unwrap()
                .insert(key, result.task_id.clone());
        }
        Ok(result)
    }
    fn get_task(&self, id: &str) -> rkdevtool_native::Result<TaskSnapshot> {
        self.tasks
            .lock()
            .unwrap()
            .get(id)
            .map(|task| task.state.borrow().clone())
            .ok_or_else(|| NativeError::new("task_not_found", "Unknown task"))
    }
    fn cancel_task(&self, id: &str) -> rkdevtool_native::Result<TaskSnapshot> {
        let tasks = self.tasks.lock().unwrap();
        let task = tasks
            .get(id)
            .ok_or_else(|| NativeError::new("task_not_found", "Unknown task"))?;
        task.cancellation.cancel();
        let snapshot = task.state.borrow().clone();
        Ok(snapshot)
    }
    async fn wait_task(&self, id: &str) -> rkdevtool_native::Result<TaskSnapshot> {
        let mut changes = self
            .tasks
            .lock()
            .unwrap()
            .get(id)
            .ok_or_else(|| NativeError::new("task_not_found", "Unknown task"))?
            .state
            .subscribe();
        loop {
            let snapshot = changes.borrow_and_update().clone();
            if snapshot.state.is_terminal() {
                return Ok(snapshot);
            }
            changes.changed().await.unwrap();
        }
    }
    fn subscribe(&self) -> broadcast::Receiver<TaskEvent> {
        self.events.subscribe()
    }
}

#[derive(Clone)]
struct Client {
    progress: Arc<Mutex<Vec<f64>>>,
    progress_seen: Arc<Notify>,
    tasks: bool,
}
impl ClientHandler for Client {
    async fn on_progress(
        &self,
        notification: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.progress.lock().unwrap().push(notification.progress);
        self.progress_seen.notify_one();
    }
    fn get_info(&self) -> ClientConfig {
        let caps = if self.tasks {
            ClientCapabilities::builder().enable_tasks().build()
        } else {
            ClientCapabilities::default()
        };
        ClientConfig::new(caps, Implementation::new("test", "1"))
    }
}
async fn connect(
    server: McpServer,
    tasks: bool,
) -> (
    RunningService<RoleClient, Client>,
    RunningService<RoleServer, McpServer>,
    Client,
) {
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let task = tokio::spawn(server.serve(server_io));
    let observer = Client {
        progress: Arc::default(),
        progress_seen: Arc::default(),
        tasks,
    };
    let client = observer.clone().serve(client_io).await.unwrap();
    (client, task.await.unwrap().unwrap(), observer)
}
fn args(value: Value) -> JsonObject {
    value.as_object().unwrap().clone()
}
fn loader(background: bool) -> CallToolRequestParams {
    let mut request = CallToolRequestParams::new("download_loader").with_arguments(args(json!({
        "device_id":"board","path":"fake.bin","confirmed":true,"background":background
    })));
    request.set_progress_token(ProgressToken(NumberOrString::String("write".into())));
    request
}
fn result(response: CallToolResponse) -> CallToolResult {
    match response {
        CallToolResponse::Complete(value) => value,
        value => panic!("Unexpected response {value:?}"),
    }
}
fn server(fake: Arc<FakeBackend>) -> McpServer {
    McpServer::with_backend(fake, WritePolicy::new(true, ["board".into()]))
}

#[tokio::test]
async fn maintenance_tools_keep_targets_and_require_policy_and_confirmation() {
    for (name, operation) in [
        ("clear_serial", "clear_serial"),
        ("switch_usb3", "switch_usb3"),
        ("export_serial_log", "export_serial_log"),
    ] {
        for enabled in [false, true] {
            let backend = FakeBackend::new();
            let mcp = McpServer::with_backend(
                backend.clone(),
                WritePolicy::new(enabled, ["board".into()]),
            );
            let (client, service, _) = connect(mcp, false).await;
            let arguments = |confirmed: bool, device_id: &str| {
                let mut value = json!({
                    "device_id": device_id,
                    "confirmed": confirmed,
                    "background": true,
                });
                if name == "export_serial_log" {
                    value["path"] = json!("console.log");
                }
                args(value)
            };
            let denied = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new(name).with_arguments(arguments(false, "board")),
                )
                .await
                .unwrap();
            assert_eq!(denied.is_error, Some(true));
            assert_eq!(
                denied.structured_content.unwrap()["error"]["code"],
                if enabled {
                    "confirmation_required"
                } else {
                    "write_disabled"
                },
            );
            assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
            if enabled {
                let denied = client
                    .peer()
                    .call_tool(
                        CallToolRequestParams::new(name).with_arguments(arguments(true, "other")),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    denied.structured_content.unwrap()["error"]["code"],
                    "device_not_allowed",
                );
                assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
                let started = client
                    .peer()
                    .call_tool(
                        CallToolRequestParams::new(name).with_arguments(arguments(true, "board")),
                    )
                    .await
                    .unwrap();
                assert_eq!(started.is_error, Some(false));
                let task_id = started.structured_content.unwrap()["operation"]["task_id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let request = backend.requests.lock().unwrap()[0].clone();
                assert_eq!(request["operation"], operation);
                assert_eq!(request["device_id"], "board");
                if name == "export_serial_log" {
                    assert_eq!(request["path"], "console.log");
                }
                backend.steps.add_permits(3);
                backend.wait_task(&task_id).await.unwrap();
            }
            client.cancel().await.unwrap();
            service.cancel().await.unwrap();
        }
    }
}

#[tokio::test]
async fn secure_mode_query_works_with_read_only_policy() {
    let backend = FakeBackend::new();
    let mcp = McpServer::with_backend(backend.clone(), WritePolicy::new(false, ["board".into()]));
    let (client, service, _) = connect(mcp, false).await;
    let peer = client.peer().clone();
    let call = tokio::spawn(async move {
        peer.call_tool(
            CallToolRequestParams::new("detect_secure_mode")
                .with_arguments(args(json!({"device_id":"board"}))),
        )
        .await
        .unwrap()
    });
    backend.start_entered.notified().await;
    backend.steps.add_permits(3);
    assert_eq!(call.await.unwrap().is_error, Some(false));
    assert_eq!(
        backend.requests.lock().unwrap()[0],
        json!({"operation":"query","device_id":"board","query":"secure_mode"}),
    );
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[tokio::test]
async fn serial_log_export_streams_progress_and_propagates_request_cancellation() {
    let backend = FakeBackend::new();
    let mcp = server(backend.clone());
    let (client, service, observer) = connect(mcp.clone(), false).await;
    let mut context = RequestContext::new(NumberOrString::Number(17), service.peer().clone());
    context
        .meta
        .set_progress_token(ProgressToken(NumberOrString::String("serial-log".into())));
    let ct = context.ct.clone();
    let call = tokio::spawn(async move {
        mcp.dispatch(
            "export_serial_log",
            args(json!({"device_id":"board","path":"console.log","confirmed":true})),
            &context,
        )
        .await
        .unwrap()
    });
    backend.start_entered.notified().await;
    backend.steps.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), observer.progress_seen.notified())
        .await
        .unwrap();
    assert!(!call.is_finished());
    ct.cancel();
    tokio::task::yield_now().await;
    backend.steps.add_permits(1);
    let result = result(call.await.unwrap());
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result.structured_content.unwrap()["operation"]["state"],
        "cancelled"
    );
    assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[tokio::test]
async fn progress_streams_while_work_is_blocked_then_stops_at_the_final_response() {
    let backend = FakeBackend::new();
    let (client, service, observer) = connect(server(backend.clone()), false).await;
    let peer = client.peer().clone();
    let call = tokio::spawn(async move { peer.call_tool_once(loader(false)).await.unwrap() });
    backend.start_entered.notified().await;
    backend.steps.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), observer.progress_seen.notified())
        .await
        .unwrap();
    assert!(
        !call.is_finished(),
        "progress must arrive while the USB operation is still blocked"
    );
    assert_eq!(
        backend.get_task("fake-0").unwrap().state,
        TaskState::Running
    );
    backend.steps.add_permits(2);
    assert_eq!(result(call.await.unwrap()).is_error, Some(false));
    let progress = observer.progress.lock().unwrap().clone();
    assert!(!progress.is_empty());
    assert!(progress.windows(2).all(|pair| pair[0] < pair[1]));
    tokio::task::yield_now().await;
    assert_eq!(*observer.progress.lock().unwrap(), progress);
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[tokio::test]
async fn background_operations_use_tasks_only_with_the_negotiated_extension() {
    for supported in [false, true] {
        let backend = FakeBackend::new();
        let mcp = server(backend.clone());
        let (client, service, _) = connect(mcp.clone(), supported).await;
        let response = client.peer().call_tool_once(loader(true)).await.unwrap();
        if supported {
            let create = match response {
                CallToolResponse::Task(create) => create,
                other => panic!("Expected standard task: {other:?}"),
            };
            let initial = client
                .peer()
                .get_task(GetTaskParams::new(create.task.task_id.clone()))
                .await
                .unwrap();
            assert_eq!(initial.task.status(), TaskStatus::Working);
            backend.steps.add_permits(3);
            backend.wait_task(&create.task.task_id).await.unwrap();
            let final_task = client
                .peer()
                .get_task(GetTaskParams::new(create.task.task_id.clone()))
                .await
                .unwrap();
            assert_eq!(final_task.task.status(), TaskStatus::Completed);
            // Native's bounded history may be evicted; the MCP advertised TTL remains valid.
            backend.tasks.lock().unwrap().clear();
            let retained = client
                .peer()
                .get_task(GetTaskParams::new(create.task.task_id))
                .await
                .unwrap();
            assert_eq!(
                retained.task.task.created_at,
                final_task.task.task.created_at
            );
            assert_eq!(
                retained.task.task.last_updated_at,
                final_task.task.task.last_updated_at
            );
        } else {
            let value = result(response);
            assert_eq!(value.structured_content.unwrap()["background"], true);
            backend.steps.add_permits(3);
        }
        client.cancel().await.unwrap();
        service.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn pending_plans_cannot_write_and_repeated_execution_uses_the_existing_operation() {
    let backend = FakeBackend::new();
    let mcp = server(backend.clone());
    let (client, service, _) = connect(mcp.clone(), false).await;
    backend.ready.store(false, Ordering::SeqCst);
    let prepare = || {
        CallToolRequestParams::new("prepare_flash")
            .with_arguments(args(json!({"device_id":"board","path":"fake.img"})))
    };
    client.peer().call_tool(prepare()).await.unwrap();
    let execute = || {
        CallToolRequestParams::new("flash_image").with_arguments(args(
            json!({"plan_id":"plan","confirmed":true,"background":true,"idempotency_key":"same"}),
        ))
    };
    assert_eq!(
        client.peer().call_tool(execute()).await.unwrap().is_error,
        Some(true)
    );
    assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
    backend.ready.store(true, Ordering::SeqCst);
    client.peer().call_tool(prepare()).await.unwrap();
    let first = client
        .peer()
        .call_tool(execute())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let second = client
        .peer()
        .call_tool(execute())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        first["operation"]["task_id"],
        second["operation"]["task_id"]
    );
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    backend.steps.add_permits(3);
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[tokio::test]
async fn cancellation_during_start_validation_prevents_task_creation_and_all_writes() {
    let backend = FakeBackend::new();
    backend.start_gate.forget_permits(100);
    let mcp = server(backend.clone());
    let (client, service, _) = connect(mcp.clone(), false).await;
    let context = RequestContext::new(NumberOrString::Number(7), service.peer().clone());
    let ct = context.ct.clone();
    let call = tokio::spawn(async move {
        mcp.dispatch(
            "download_loader",
            args(json!({"device_id":"board","path":"fake.bin","confirmed":true})),
            &context,
        )
        .await
        .unwrap()
    });
    backend.start_entered.notified().await;
    ct.cancel();
    tokio::task::yield_now().await;
    backend.start_gate.add_permits(1);
    assert_eq!(result(call.await.unwrap()).is_error, Some(true));
    assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
    assert_eq!(backend.writes.load(Ordering::SeqCst), 0);
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[tokio::test]
async fn cancelling_a_watch_request_does_not_cancel_the_observed_operation() {
    let backend = FakeBackend::new();
    let mcp = server(backend.clone());
    let task = backend
        .start(
            OperationRequest::DownloadLoader {
                device_id: "board".into(),
                path: "fake.bin".into(),
            },
            CancellationToken::default(),
        )
        .await
        .unwrap();
    let (client, service, _) = connect(mcp.clone(), false).await;
    let context = RequestContext::new(NumberOrString::Number(8), service.peer().clone());
    let ct = context.ct.clone();
    let id = task.task_id.clone();
    let watch = tokio::spawn(async move {
        mcp.dispatch(
            "watch_operation",
            args(json!({"task_id":id,"timeout_ms":300000})),
            &context,
        )
        .await
        .unwrap()
    });
    ct.cancel();
    assert_eq!(result(watch.await.unwrap()).is_error, Some(false));
    assert!(!backend
        .tasks
        .lock()
        .unwrap()
        .get(&task.task_id)
        .unwrap()
        .cancellation
        .is_cancelled());
    backend.steps.add_permits(3);
    assert_eq!(
        backend.wait_task(&task.task_id).await.unwrap().state,
        TaskState::Completed
    );
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[test]
fn session_request_ids_and_preparation_modes_do_not_cross_scopes() {
    let backend = FakeBackend::new();
    let first = server(backend);
    let second = first.new_session();
    first
        .requests
        .lock()
        .unwrap()
        .insert("Number(1)".into(), "one".into());
    second
        .requests
        .lock()
        .unwrap()
        .insert("Number(1)".into(), "two".into());
    assert_eq!(first.requests.lock().unwrap()["Number(1)"], "one");
    assert!(parse::<PrepareArgs>(args(
        json!({"device_id":"board","path":"file","mode":"firmwaree"})
    ))
    .is_err());
    let args: PrepareArgs = parse(args(
        json!({"device_id":"board","path":"file","partition":"boot"}),
    ))
    .unwrap();
    assert!(args.request().is_err());
}

#[tokio::test]
async fn identical_request_ids_in_two_sessions_cancel_only_the_owning_operation() {
    let backend = FakeBackend::new();
    let first = server(backend.clone());
    let second = first.new_session();
    let a = backend
        .start(
            OperationRequest::DownloadLoader {
                device_id: "board".into(),
                path: "fake".into(),
            },
            CancellationToken::default(),
        )
        .await
        .unwrap();
    let b = backend
        .start(
            OperationRequest::DownloadLoader {
                device_id: "board".into(),
                path: "fake".into(),
            },
            CancellationToken::default(),
        )
        .await
        .unwrap();
    first.requests.lock().unwrap().insert(
        format!("{:?}", NumberOrString::Number(99)),
        a.task_id.clone(),
    );
    second.requests.lock().unwrap().insert(
        format!("{:?}", NumberOrString::Number(99)),
        b.task_id.clone(),
    );
    let (client_a, service_a, _) = connect(first, false).await;
    let (client_b, service_b, _) = connect(second, false).await;
    client_a
        .peer()
        .notify_cancelled(CancelledNotificationParam::new(
            Some(NumberOrString::Number(99)),
            None,
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if backend
                .tasks
                .lock()
                .unwrap()
                .get(&a.task_id)
                .unwrap()
                .cancellation
                .is_cancelled()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!backend
        .tasks
        .lock()
        .unwrap()
        .get(&b.task_id)
        .unwrap()
        .cancellation
        .is_cancelled());
    backend.cancel_task(&b.task_id).unwrap();
    backend.steps.add_permits(6);
    assert_eq!(
        backend.wait_task(&a.task_id).await.unwrap().state,
        TaskState::Cancelled
    );
    assert_eq!(
        backend.wait_task(&b.task_id).await.unwrap().state,
        TaskState::Cancelled
    );
    client_a.cancel().await.unwrap();
    service_a.cancel().await.unwrap();
    client_b.cancel().await.unwrap();
    service_b.cancel().await.unwrap();
}

#[tokio::test]
async fn standard_task_cancel_acknowledges_then_reports_the_actual_cancelled_state() {
    let backend = FakeBackend::new();
    let (client, service, _) = connect(server(backend.clone()), true).await;
    let create = match client.peer().call_tool_once(loader(true)).await.unwrap() {
        CallToolResponse::Task(create) => create,
        other => panic!("Expected task: {other:?}"),
    };
    client
        .peer()
        .cancel_task(CancelTaskParams::new(create.task.task_id.clone()))
        .await
        .unwrap();
    backend.steps.add_permits(1);
    backend.wait_task(&create.task.task_id).await.unwrap();
    let outcome = client
        .peer()
        .get_task(GetTaskParams::new(create.task.task_id))
        .await
        .unwrap();
    assert_eq!(outcome.task.status(), TaskStatus::Cancelled);
    assert_eq!(backend.writes.load(Ordering::SeqCst), 0);
    client.cancel().await.unwrap();
    service.cancel().await.unwrap();
}

#[test]
fn a_long_running_task_retains_its_terminal_result_after_completion() {
    let backend = FakeBackend::new();
    let mcp = server(backend.clone());
    let mut snapshot = TaskSnapshot {
        task_id: "long".into(),
        device_id: "board".into(),
        state: TaskState::Running,
        progress: None,
        result: None,
        error: None,
    };
    let (state, _) = watch::channel(snapshot.clone());
    backend.tasks.lock().unwrap().insert(
        "long".into(),
        FakeTask {
            state,
            cancellation: CancellationToken::default(),
        },
    );
    mcp.remember(&snapshot);
    mcp.tasks
        .lock()
        .unwrap()
        .get_mut("long")
        .unwrap()
        .created_at -= Duration::from_secs(20 * 60);
    snapshot.state = TaskState::Completed;
    snapshot.result = Some(json!({"written":true}));
    let task = mcp.task_result(snapshot);
    assert!(task.task.ttl_ms.unwrap() >= 35 * 60 * 1000);
    backend.tasks.lock().unwrap().clear();
    assert_eq!(
        mcp.retained_task("long").unwrap().state,
        TaskState::Completed
    );
}
