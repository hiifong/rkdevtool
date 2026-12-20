use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, MutexGuard,
};
use std::time::{Duration, Instant};

use futures::FutureExt;
use rkdevtool_core::{
    ByteSource, CancellationToken, DeviceIo, DeviceSession, FlashOptions, OperationEvent,
    ResetOpcode, StorageIndex, ValidatedFlashPlan, WriteImageRequest, WriteTarget,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, watch};

use crate::connection::{Connection, DeviceProvider, UsbProvider};
use crate::source::{FileSink, FileSource};
use crate::*;

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

const PLAN_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_PLANS: usize = 128;
const MAX_FINISHED_TASKS: usize = 256;
const EVENT_CAPACITY: usize = 256;

/// Cloneable service handle. Each device has one operation at a time; event
/// consumers cannot slow USB transfers. Snapshots remain available after lag.
#[derive(Clone)]
pub struct NativeService {
    inner: Arc<Inner>,
}
struct Inner {
    cache_dir: PathBuf,
    provider: Arc<dyn DeviceProvider>,
    state: Mutex<State>,
    events: broadcast::Sender<TaskEvent>,
    next_id: AtomicU64,
}
#[derive(Default)]
struct State {
    busy: HashMap<String, String>,
    tasks: HashMap<String, TaskRecord>,
    plans: HashMap<String, Plan>,
    keys: HashMap<String, (String, String)>,
    ram_loaders: HashMap<String, RamLoader>,
}
struct RamLoader {
    instance: String,
    sha256: String,
}
struct TaskRecord {
    snapshot: watch::Sender<TaskSnapshot>,
    cancellation: CancellationToken,
    sequence: u64,
    finished: Option<Instant>,
    reservation: String,
}
#[derive(Clone)]
struct Plan {
    request: OperationRequest,
    inputs: Vec<String>,
    flash: Option<ValidatedFlashPlan>,
    batch: Option<Vec<BatchImage>>,
    geometry: Option<Geometry>,
    erase: Option<(u64, Option<u64>)>,
    created: Instant,
}
#[derive(Clone, PartialEq, Eq)]
struct Geometry {
    storage: StorageIndex,
    sectors: u32,
    block_size: u16,
}
#[derive(Clone)]
struct BatchImage {
    storage: StorageIndex,
    path: PathBuf,
    flash: ValidatedFlashPlan,
}
type Session = DeviceSession<Connection>;

// Core validates the complete, bounded log snapshot before its first write.
// Defer create_new until then so unsupported/malformed replies leave no file.
struct SerialLogFileSink<'a> {
    path: &'a Path,
}

#[async_trait::async_trait]
impl rkdevtool_core::ByteSink for SerialLogFileSink<'_> {
    async fn write(&mut self, bytes: &[u8]) -> rkdevtool_core::Result<()> {
        let mut file = FileSink::create(self.path)
            .await
            .map_err(|error| rkdevtool_core::Error::io(error.to_string()))?;
        rkdevtool_core::ByteSink::write(&mut file, bytes).await?;
        file.flush()
            .await
            .map_err(|error| rkdevtool_core::Error::io(error.to_string()))?;
        Ok(())
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
    fn id(&self, kind: &str) -> String {
        format!(
            "{kind}-{}-{}",
            std::process::id(),
            self.next_id.fetch_add(1, Ordering::Relaxed)
        )
    }
    fn update(
        &self,
        id: &str,
        state: Option<TaskState>,
        progress: Option<TaskProgress>,
        message: Option<String>,
        outcome: Option<Result<Value>>,
    ) {
        let mut data = self.state();
        let Some(task) = data.tasks.get_mut(id) else {
            return;
        };
        if task.snapshot.borrow().state.is_terminal() {
            return;
        }
        let mut snapshot = task.snapshot.borrow().clone();
        if let Some(state) = state {
            snapshot.state = state;
        }
        if let Some(progress) = progress {
            snapshot.progress = Some(progress);
        }
        if let Some(outcome) = outcome {
            match outcome {
                Ok(value) => {
                    snapshot.state = TaskState::Completed;
                    snapshot.result = Some(value);
                }
                Err(error) => {
                    snapshot.state = if error.code == "cancelled" {
                        TaskState::Cancelled
                    } else {
                        TaskState::Failed
                    };
                    snapshot.error = Some(error);
                }
            }
            task.finished = Some(Instant::now());
        }
        task.sequence += 1;
        let event = TaskEvent {
            task_id: id.into(),
            sequence: task.sequence,
            kind: if snapshot.state.is_terminal() {
                "finished"
            } else if snapshot.progress.is_some() {
                "progress"
            } else {
                "state"
            }
            .into(),
            progress: snapshot.progress.clone(),
            message,
            snapshot: Some(snapshot.clone()),
        };
        task.snapshot.send_replace(snapshot);
        if task.finished.is_some() {
            let device_id = task.snapshot.borrow().device_id.clone();
            let owner = task.reservation.clone();
            release_reservation(&mut data, &device_id, &owner);
        }
        let _ = self.events.send(event);
        prune_tasks(&mut data);
    }
}

/// Releases a reservation even if a worker panics or its runtime is shut down.
struct Reservation {
    inner: Arc<Inner>,
    device_id: String,
    owner: String,
    task_id: Option<String>,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(task_id) = &self.task_id {
            let cancelled = self
                .inner
                .state()
                .tasks
                .get(task_id)
                .is_some_and(|task| task.cancellation.is_cancelled());
            let error = if cancelled {
                NativeError::new("cancelled", "Operation cancelled")
            } else {
                NativeError::new(
                    "worker_terminated",
                    "Operation worker terminated before completion",
                )
            };
            self.inner
                .update(task_id, None, None, None, Some(Err(error)));
        }
        release_reservation(&mut self.inner.state(), &self.device_id, &self.owner);
    }
}

impl NativeService {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self::with_provider(cache_dir, Arc::new(UsbProvider))
    }
    fn with_provider(cache_dir: PathBuf, provider: Arc<dyn DeviceProvider>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            inner: Arc::new(Inner {
                cache_dir,
                provider,
                state: Mutex::new(State::default()),
                events,
                next_id: AtomicU64::new(1),
            }),
        }
    }
    pub fn cache_dir(&self) -> &Path {
        &self.inner.cache_dir
    }
    pub fn has_active_tasks(&self) -> bool {
        self.inner
            .state()
            .tasks
            .values()
            .any(|task| !task.snapshot.borrow().state.is_terminal())
    }
    pub fn is_device_busy(&self, device_id: &str) -> bool {
        self.inner.state().busy.contains_key(device_id)
    }
    pub fn list_tasks(&self) -> Vec<TaskSnapshot> {
        let mut tasks: Vec<_> = self
            .inner
            .state()
            .tasks
            .values()
            .map(|task| task.snapshot.borrow().clone())
            .collect();
        tasks.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        tasks
    }
    pub async fn list_devices(&self) -> Result<Vec<DeviceDescriptor>> {
        self.inner.provider.list().await
    }
    pub async fn inspect_firmware(&self, path: &Path) -> Result<Value> {
        let mut source = FileSource::open(path).await?;
        let index = rkdevtool_formats::inspect(&mut source)
            .await
            .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
        Ok(json!(index))
    }
    pub async fn extract_firmware(&self, input: &Path, output: &Path) -> Result<Value> {
        crate::source::extract_firmware(input, output).await
    }
    fn reserve(&self, device_id: &str) -> Result<Reservation> {
        self.reserve_with_cancellation(device_id, &CancellationToken::default())
    }
    fn reserve_with_cancellation(
        &self,
        device_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<Reservation> {
        let mut state = self.inner.state();
        check_cancelled(cancellation)?;
        if state.busy.contains_key(device_id) {
            return Err(NativeError::new(
                "device_busy",
                format!("Device {device_id} already has an active operation"),
            ));
        }
        let owner = self.inner.id("reservation");
        state.busy.insert(device_id.into(), owner.clone());
        Ok(Reservation {
            inner: self.inner.clone(),
            device_id: device_id.into(),
            owner,
            task_id: None,
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<TaskEvent> {
        self.inner.events.subscribe()
    }
    pub fn get_task(&self, task_id: &str) -> Result<TaskSnapshot> {
        self.inner
            .state()
            .tasks
            .get(task_id)
            .map(|task| task.snapshot.borrow().clone())
            .ok_or_else(|| NativeError::new("task_not_found", "Task is unknown or has expired"))
    }
    pub fn cancel_task(&self, task_id: &str) -> Result<TaskSnapshot> {
        let state = self.inner.state();
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| NativeError::new("task_not_found", "Task is unknown or has expired"))?;
        if !task.snapshot.borrow().state.is_terminal() {
            task.cancellation.cancel();
        }
        let snapshot = task.snapshot.borrow().clone();
        Ok(snapshot)
    }
    pub async fn wait_task(&self, task_id: &str) -> Result<TaskSnapshot> {
        let mut changes = self
            .inner
            .state()
            .tasks
            .get(task_id)
            .ok_or_else(|| NativeError::new("task_not_found", "Task is unknown or has expired"))?
            .snapshot
            .subscribe();
        loop {
            let snapshot = changes.borrow_and_update().clone();
            if snapshot.state.is_terminal() {
                return Ok(snapshot);
            }
            changes
                .changed()
                .await
                .map_err(|_| NativeError::new("worker_terminated", "Task service stopped"))?;
        }
    }
    /// Preparation reads files and device metadata only. Maskrom and a requested
    /// storage change produce a pending plan rather than silently writing Loader.
    pub async fn prepare(&self, request: OperationRequest) -> Result<PreparedOperation> {
        validate_request(&request).await?;
        let _reservation = self.reserve(request.device_id())?;
        let inputs = fingerprints(&request, None).await?;
        let descriptor = self
            .list_devices()
            .await?
            .into_iter()
            .find(|item| item.id == request.device_id())
            .ok_or_else(|| {
                NativeError::new("device_disconnected", "Selected device is not connected")
            })?;
        let mut session = self
            .session(request.device_id(), None, CancellationToken::default())
            .await?;
        let probes_flash = matches!(
            request,
            OperationRequest::Upgrade { .. }
                | OperationRequest::WriteImage { .. }
                | OperationRequest::DownloadImages { .. }
                | OperationRequest::Erase { .. }
                | OperationRequest::Export { .. }
        );
        let probed = if probes_flash {
            geometry(&mut session).await.map(Some)
        } else {
            Ok(None)
        };
        // Some USB descriptors retain the Maskrom mode bit after RAM Loader
        // starts. Probe the protocol instead of rejecting a working interface.
        let loader_refresh = if let OperationRequest::Upgrade { path, .. } = &request {
            if let Some(storage) = probed
                .as_ref()
                .ok()
                .and_then(|g| g.as_ref())
                .map(|g| g.storage)
                .filter(|s| rkdevtool_core::session::is_raw_nand(*s))
            {
                match packaged_ram_loader(
                    &mut FileSource::open(path).await?,
                    Some((&mut session, storage)),
                )
                .await?
                {
                    Some(bytes) => !self.has_ram_loader(
                        request.device_id(),
                        &mut session,
                        &loader_digest(&bytes),
                    ),
                    None => false,
                }
            } else {
                false
            }
        } else {
            false
        };
        let needs_loader = loader_refresh
            || (probes_flash && descriptor.mode.eq_ignore_ascii_case("maskrom") && probed.is_err());
        let mut flash = None;
        let mut batch = None;
        let mut target_geometry = None;
        let mut erase = None;
        let summary = if !probes_flash {
            json!({"ready":true,"request":request})
        } else if loader_refresh {
            json!({"ready":false,"reason":"loader_refresh_required","request":request})
        } else if needs_loader {
            json!({"ready":false,"reason":"needs_loader","request":request})
        } else {
            let probed = probed?.expect("flash requests probe geometry");
            let current = probed.storage;
            if requested_storages(&request)?
                .iter()
                .any(|storage| *storage != current)
            {
                json!({"ready":false,"reason":"storage_selection_required","current_storage":rkdevtool_core::session::storage_name(current),"request":request})
            } else {
                target_geometry = Some(probed);
                flash = prepare_single(&mut session, &request).await?;
                if let OperationRequest::Erase {
                    partition,
                    start,
                    count,
                    all,
                    ..
                } = &request
                {
                    erase = Some(
                        erase_range(&mut session, partition.as_deref(), *start, *count, *all)
                            .await?,
                    );
                }
                if let OperationRequest::DownloadImages {
                    rows,
                    force_by_address,
                    verify,
                    ..
                } = &request
                {
                    batch = Some(
                        prepare_batch(
                            &mut session,
                            rows,
                            *force_by_address,
                            *verify,
                            false,
                            &CancellationToken::default(),
                        )
                        .await?,
                    );
                }
                match (&flash, &batch) {
                    (Some(plan), _) => json!({"ready":true,"flash":plan.summary()}),
                    (_, Some(plans)) => {
                        json!({"ready":true,"images":plans.iter().map(|image| image.flash.summary()).collect::<Vec<_>>(),"downloads_loader":matches!(&request,OperationRequest::DownloadImages { rows, .. } if rows.iter().any(|row| row.enabled && is_loader(&row.name)))})
                    }
                    _ => json!({"ready":true,"request":request}),
                }
            }
        };
        let plan_id = self.inner.id("plan");
        let result = PreparedOperation {
            plan_id: plan_id.clone(),
            device_id: request.device_id().into(),
            needs_loader,
            summary,
        };
        let mut state = self.inner.state();
        state
            .plans
            .retain(|_, plan| plan.created.elapsed() < PLAN_TTL);
        if state.plans.len() >= MAX_PLANS {
            return Err(NativeError::new(
                "plan_limit",
                "Too many pending plans; execute one or wait for expiration",
            ));
        }
        state.plans.insert(
            plan_id,
            Plan {
                request,
                inputs,
                flash,
                batch,
                geometry: target_geometry,
                erase,
                created: Instant::now(),
            },
        );
        Ok(result)
    }
    pub async fn start(&self, request: OperationRequest) -> Result<TaskSnapshot> {
        self.start_with_cancellation(request, CancellationToken::default())
            .await
    }
    /// Share cancellation with a host request before validation starts. A
    /// cancellation observed during validation prevents device reservation and IO.
    pub async fn start_with_cancellation(
        &self,
        request: OperationRequest,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot> {
        check_cancelled(&cancellation)?;
        let validated = validate_request(&request).await;
        check_cancelled(&cancellation)?;
        validated?;
        let reservation = self.reserve_with_cancellation(request.device_id(), &cancellation)?;
        self.launch(request, reservation, None, cancellation)
    }
    pub async fn start_plan(
        &self,
        plan_id: &str,
        idempotency_key: Option<String>,
    ) -> Result<TaskSnapshot> {
        self.start_plan_with_cancellation(plan_id, idempotency_key, CancellationToken::default())
            .await
    }
    /// The supplied token belongs only to a newly created task. Idempotent
    /// retries return the original task without replacing its cancellation token.
    pub async fn start_plan_with_cancellation(
        &self,
        plan_id: &str,
        idempotency_key: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot> {
        check_cancelled(&cancellation)?;
        if idempotency_key
            .as_ref()
            .is_some_and(|key| key.trim().is_empty() || key.len() > 256)
        {
            return Err(NativeError::invalid(
                "Idempotency key must contain 1-256 characters",
            ));
        }
        // Keep consumption, the key and device reservation atomic.
        let mut state = self.inner.state();
        check_cancelled(&cancellation)?;
        if let Some(key) = &idempotency_key {
            if let Some((previous_plan, task_id)) = state.keys.get(key) {
                if previous_plan != plan_id {
                    return Err(NativeError::new(
                        "idempotency_conflict",
                        "Idempotency key is bound to another plan",
                    ));
                }
                return state
                    .tasks
                    .get(task_id)
                    .map(|task| task.snapshot.borrow().clone())
                    .ok_or_else(|| {
                        NativeError::new("task_not_found", "Idempotent task has expired")
                    });
            }
        }
        let plan = state.plans.get(plan_id).ok_or_else(|| {
            NativeError::new(
                "plan_not_found",
                "Plan was consumed, expired, or is unknown",
            )
        })?;
        if plan.created.elapsed() >= PLAN_TTL {
            state.plans.remove(plan_id);
            return Err(NativeError::new(
                "plan_expired",
                "Prepare the operation again",
            ));
        }
        let device_id = plan.request.device_id().to_string();
        check_cancelled(&cancellation)?;
        if state.busy.contains_key(&device_id) {
            return Err(NativeError::new(
                "device_busy",
                "Selected device already has an active operation",
            ));
        }
        let owner = self.inner.id("reservation");
        state.busy.insert(device_id.clone(), owner.clone());
        let plan = state.plans.remove(plan_id).expect("plan checked");
        let task_id = self.inner.id("task");
        let (snapshot, cancellation) = insert_task(
            &mut state,
            task_id.clone(),
            &device_id,
            &owner,
            cancellation,
        );
        if let Some(key) = idempotency_key {
            state.keys.insert(key, (plan_id.into(), task_id.clone()));
        }
        drop(state);
        let reservation = Reservation {
            inner: self.inner.clone(),
            device_id,
            owner,
            task_id: Some(task_id),
        };
        self.spawn(plan.request.clone(), cancellation, reservation, Some(plan));
        Ok(snapshot)
    }
    fn launch(
        &self,
        request: OperationRequest,
        mut reservation: Reservation,
        plan: Option<Plan>,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot> {
        let id = self.inner.id("task");
        let mut state = self.inner.state();
        check_cancelled(&cancellation)?;
        let (snapshot, cancellation) = insert_task(
            &mut state,
            id.clone(),
            request.device_id(),
            &reservation.owner,
            cancellation,
        );
        drop(state);
        reservation.task_id = Some(id);
        self.spawn(request, cancellation, reservation, plan);
        Ok(snapshot)
    }
    fn spawn(
        &self,
        request: OperationRequest,
        cancellation: CancellationToken,
        reservation: Reservation,
        plan: Option<Plan>,
    ) {
        let service = self.clone();
        tokio::spawn(async move {
            let task_id = reservation
                .task_id
                .as_ref()
                .expect("worker task ID")
                .clone();
            let result = AssertUnwindSafe(async {
                check_cancelled(&cancellation)?;
                service
                    .inner
                    .update(&task_id, Some(TaskState::Running), None, None, None);
                service.execute(request, &task_id, cancellation, plan).await
            })
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                Err(NativeError::new(
                    "worker_panicked",
                    "Operation worker panicked",
                ))
            });
            // execute owns and drops the connection before the reservation ends.
            service
                .inner
                .update(&task_id, None, None, None, Some(result));
            drop(reservation);
        });
    }
    pub async fn run(&self, request: OperationRequest) -> Result<Value> {
        let task = self.start(request).await?;
        let task = self.wait_task(&task.task_id).await?;
        task.result.ok_or_else(|| {
            task.error.unwrap_or_else(|| {
                NativeError::new("operation_failed", "Task did not return a result")
            })
        })
    }
    async fn session(
        &self,
        id: &str,
        task: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<Session> {
        check_cancelled(&cancellation)?;
        let device = self.inner.provider.open(id).await?;
        let inner = self.inner.clone();
        let task = task.map(str::to_owned);
        Ok(DeviceSession::new(id, device)
            .with_cancellation(cancellation)
            .with_events(move |event: OperationEvent| {
                if let Some(task) = &task {
                    inner.update(
                        task,
                        None,
                        Some(TaskProgress {
                            stage: event.stage,
                            completed: event.completed,
                            total: event.total,
                            partition: event.target,
                        }),
                        Some(event.message),
                        None,
                    );
                }
            }))
    }
    fn has_ram_loader(&self, id: &str, session: &mut Session, sha256: &str) -> bool {
        let Some(instance) = session.device_mut().connection_instance() else {
            return false;
        };
        self.inner
            .state()
            .ram_loaders
            .get(id)
            .is_some_and(|loader| loader.instance == instance && loader.sha256 == sha256)
    }
    fn remember_ram_loader(&self, id: &str, session: &mut Session, sha256: String) {
        let instance = session.device_mut().connection_instance();
        let mut state = self.inner.state();
        if let Some(instance) = instance {
            state
                .ram_loaders
                .insert(id.into(), RamLoader { instance, sha256 });
        } else {
            state.ram_loaders.remove(id);
        }
    }
    async fn execute(
        &self,
        request: OperationRequest,
        task: &str,
        cancellation: CancellationToken,
        plan: Option<Plan>,
    ) -> Result<Value> {
        check_cancelled(&cancellation)?;
        // Prepared requests can outlive filesystem changes. Revalidate before
        // acquiring USB; create_new still guards changes during the transfer.
        validate_request(&request).await?;
        check_cancelled(&cancellation)?;
        if let Some(plan) = &plan {
            if fingerprints(&request, Some(&cancellation)).await? != plan.inputs {
                return Err(NativeError::new(
                    "invalid_input",
                    "Input changed after preparation; prepare again",
                ));
            }
        }
        let mut session = self
            .session(request.device_id(), Some(task), cancellation.clone())
            .await?;
        if let Some(expected) = plan.as_ref().and_then(|plan| plan.geometry.as_ref()) {
            if geometry(&mut session).await?.ne(expected) {
                return Err(NativeError::invalid(
                    "Device storage or geometry changed after preparation; prepare again",
                ));
            }
        }
        match &request {
            OperationRequest::Query { query, .. } => query_device(&mut session, query).await,
            OperationRequest::DownloadLoader { path, .. } => {
                self.inner.state().ram_loaders.remove(request.device_id());
                let digest =
                    download_ram_loader(&mut session, &mut FileSource::open(path).await?).await?;
                self.remember_ram_loader(request.device_id(), &mut session, digest);
                Ok(json!({"loader_downloaded":true,"rebooted":false}))
            }
            OperationRequest::Upgrade {
                path,
                verify,
                no_reboot,
                ..
            } => {
                let mut source = FileSource::open(path).await?;
                let current = geometry(&mut session).await;
                let original_storage = current.as_ref().ok().map(|geometry| geometry.storage);
                let replacement = if let Some(storage) =
                    original_storage.filter(|s| rkdevtool_core::session::is_raw_nand(*s))
                {
                    match packaged_ram_loader(&mut source, Some((&mut session, storage))).await? {
                        Some(bytes)
                            if !self.has_ram_loader(
                                request.device_id(),
                                &mut session,
                                &loader_digest(&bytes),
                            ) =>
                        {
                            Some(bytes)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let refreshed = if let Some(bytes) = replacement {
                    // Accessible flash does not prove that an existing Loader
                    // supports physical NAND erase/write/readback commands.
                    // Validate the packaged RAM payload before leaving it.
                    check_cancelled(&cancellation)?;
                    self.inner.state().ram_loaders.remove(request.device_id());
                    self.inner.update(
                        task,
                        None,
                        Some(TaskProgress {
                            stage: "loader_refresh".into(),
                            completed: 0,
                            total: None,
                            partition: None,
                        }),
                        Some("Preparing the firmware RAM Loader for NAND upgrade".into()),
                        None,
                    );
                    session.reset(ResetOpcode::Maskrom).await?;
                    check_cancelled(&cancellation)?;
                    session.device_mut().reconnect_maskrom().await?;
                    check_cancelled(&cancellation)?;
                    let digest = loader_digest(&bytes);
                    session
                        .download_loader(&mut rkdevtool_core::MemorySource(bytes))
                        .await?;
                    // The bounded payload was validated before reset. Record
                    // provenance only after complete download and readiness.
                    self.remember_ram_loader(request.device_id(), &mut session, digest);
                    true
                } else if current.is_err()
                    && self.list_devices().await?.iter().any(|item| {
                        item.id == request.device_id() && item.mode.eq_ignore_ascii_case("maskrom")
                    })
                {
                    check_cancelled(&cancellation)?;
                    self.inner.state().ram_loaders.remove(request.device_id());
                    let digest = download_ram_loader(&mut session, &mut source).await?;
                    self.remember_ram_loader(request.device_id(), &mut session, digest);
                    true
                } else {
                    // A descriptor that claims Loader must not hide its query
                    // failure by attempting Maskrom control writes.
                    current?;
                    false
                };
                check_cancelled(&cancellation)?;
                if refreshed {
                    if let Some(original) = original_storage {
                        let selected = session.device_mut().storage().await?;
                        if !same_storage_media(original, selected) {
                            session.switch_storage(original).await?;
                            check_cancelled(&cancellation)?;
                            if !same_storage_media(original, session.device_mut().storage().await?)
                            {
                                return Err(NativeError::invalid(
                                    "The firmware RAM Loader could not restore the selected storage",
                                ));
                            }
                        }
                    }
                }
                let prepared = match plan.filter(|_| !refreshed).and_then(|plan| plan.flash) {
                    Some(plan) => plan,
                    None => {
                        session
                            .prepare_flash(
                                &mut source,
                                FlashOptions {
                                    verify: *verify,
                                    no_reboot: *no_reboot,
                                },
                            )
                            .await?
                    }
                };
                if prepared.summary().reboot {
                    self.inner.state().ram_loaders.remove(request.device_id());
                }
                let result = session.execute_flash(&mut source, prepared).await?;
                Ok(json!(result))
            }
            OperationRequest::WriteImage {
                path,
                partition,
                address,
                storage,
                no_reboot,
                verify,
                ..
            } => {
                if let Some(storage) = storage {
                    session.switch_storage(parse_storage(storage)?).await?;
                }
                let mut source = FileSource::open(path).await?;
                let prepared = match plan.and_then(|plan| plan.flash) {
                    Some(plan) => plan,
                    None => {
                        session
                            .prepare_image(
                                &mut source,
                                image_request(
                                    path,
                                    partition.as_deref(),
                                    *address,
                                    *verify,
                                    !no_reboot,
                                )?,
                            )
                            .await?
                    }
                };
                if prepared.summary().reboot {
                    self.inner.state().ram_loaders.remove(request.device_id());
                }
                Ok(json!(session.execute_flash(&mut source, prepared).await?))
            }
            OperationRequest::DownloadImages {
                rows,
                force_by_address,
                no_reboot,
                verify,
                ..
            } => {
                self.execute_batch(
                    &mut session,
                    rows,
                    *force_by_address,
                    *no_reboot,
                    *verify,
                    &cancellation,
                    plan.and_then(|plan| plan.batch),
                )
                .await
            }
            OperationRequest::Erase {
                partition,
                start,
                count,
                all,
                ..
            } => {
                let (start, count) =
                    erase_range(&mut session, partition.as_deref(), *start, *count, *all).await?;
                if plan
                    .as_ref()
                    .and_then(|plan| plan.erase)
                    .is_some_and(|range| range != (start, count))
                {
                    return Err(NativeError::invalid(
                        "Erase partition boundaries changed after preparation; prepare again",
                    ));
                }
                Ok(json!(session.erase(start, count).await?))
            }
            OperationRequest::Export {
                path, start, count, ..
            } => {
                validate_export(&mut session, path, *start, *count).await?;
                let mut sink = FileSink::create(path).await?;
                let result = session.export(&mut sink, *start, *count).await?;
                sink.flush().await?;
                Ok(json!({"path":path,"result":result}))
            }
            OperationRequest::Reboot { maskrom, .. } => {
                self.inner.state().ram_loaders.remove(request.device_id());
                session
                    .reset(if *maskrom {
                        ResetOpcode::Maskrom
                    } else {
                        ResetOpcode::Reset
                    })
                    .await?;
                check_cancelled(&cancellation)?;
                if *maskrom {
                    session.device_mut().reconnect_maskrom().await?;
                    check_cancelled(&cancellation)?;
                }
                Ok(json!({"rebooted":true,"maskrom":maskrom}))
            }
            OperationRequest::SwitchStorage { storage, .. } => {
                session.switch_storage(parse_storage(storage)?).await?;
                Ok(json!({"storage":storage}))
            }
            OperationRequest::ClearSerial { .. } => {
                session.clear_serial().await?;
                Ok(json!({"serial_cleared":true}))
            }
            OperationRequest::ExportSerialLog { path, .. } => {
                let mut sink = SerialLogFileSink { path };
                let bytes = session.export_serial_log(&mut sink).await?;
                Ok(json!({"path":path,"bytes_exported":bytes}))
            }
            OperationRequest::SwitchUsb3 { .. } => {
                self.inner.state().ram_loaders.remove(request.device_id());
                let seed = format!(
                    "{}:{:?}",
                    self.inner.id("usb3"),
                    std::time::SystemTime::now()
                );
                let digest = Sha256::digest(seed.as_bytes());
                let tag = format!(
                    "{:08X}",
                    u32::from_be_bytes(digest[..4].try_into().unwrap())
                );
                Ok(json!(
                    session
                        .switch_usb3(tag.as_bytes().try_into().unwrap())
                        .await?
                ))
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn execute_batch(
        &self,
        session: &mut Session,
        rows: &[ImageRow],
        force: bool,
        no_reboot: bool,
        verify: bool,
        cancellation: &CancellationToken,
        prepared: Option<Vec<BatchImage>>,
    ) -> Result<Value> {
        let loader = rows.iter().find(|row| row.enabled && is_loader(&row.name));
        if let Some(loader) = loader {
            self.inner.state().ram_loaders.remove(session.device_id());
            let digest =
                download_ram_loader(session, &mut FileSource::open(&loader.path).await?).await?;
            let device_id = session.device_id().to_owned();
            self.remember_ram_loader(&device_id, session, digest);
            if !loader.storage.trim().is_empty() {
                session
                    .switch_storage(parse_storage(&loader.storage)?)
                    .await?;
            }
        }
        let plans = match prepared {
            Some(plans) => plans,
            None => prepare_batch(session, rows, force, verify, true, cancellation).await?,
        };
        let mut results = Vec::new();
        for image in plans {
            session.switch_storage(image.storage).await?;
            results.push(
                session
                    .execute_flash(&mut FileSource::open(&image.path).await?, image.flash)
                    .await?,
            );
        }
        let rebooted = !results.is_empty() && !no_reboot;
        if rebooted {
            check_cancelled(cancellation)?;
            self.inner.state().ram_loaders.remove(session.device_id());
            session.reset(ResetOpcode::Reset).await?;
        }
        Ok(json!({"images":results,"loader_downloaded":loader.is_some(),"rebooted":rebooted}))
    }
}

/// Download RAM boot entries from a standalone Loader or a bounded firmware
/// member. This path never persists IDBlock, extracts files, or resets a device.
async fn download_ram_loader(session: &mut Session, source: &mut dyn ByteSource) -> Result<String> {
    let mut signature = [0; 4];
    if source.len() >= signature.len() as u64 {
        rkdevtool_formats::read_exact_at(source, 0, &mut signature)
            .await
            .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    }
    if matches!(&signature, b"RKFW" | b"RKAF" | b"SSFW") {
        let bytes = packaged_ram_loader(source, None)
            .await?
            .ok_or_else(|| NativeError::new("needs_loader", "Firmware contains no RAM Loader"))?;
        let digest = loader_digest(&bytes);
        session
            .download_loader(&mut rkdevtool_core::MemorySource(bytes))
            .await?;
        Ok(digest)
    } else {
        let bytes = rkdevtool_formats::read_region(source, 0, source.len(), 64 * 1024 * 1024)
            .await
            .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
        rkdevtool_core::validate_loader(&bytes)?;
        let digest = loader_digest(&bytes);
        session
            .download_loader(&mut rkdevtool_core::MemorySource(bytes))
            .await?;
        Ok(digest)
    }
}

fn loader_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Bounded package inspection and complete RAM-table validation happen before
/// any reset. No extracted files or USB writes are needed for this decision.
async fn packaged_ram_loader(
    source: &mut dyn ByteSource,
    target: Option<(&mut Session, StorageIndex)>,
) -> Result<Option<Vec<u8>>> {
    let mut signature = [0; 4];
    if source.len() < signature.len() as u64 {
        return Ok(None);
    }
    rkdevtool_formats::read_exact_at(source, 0, &mut signature)
        .await
        .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    if !matches!(&signature, b"RKFW" | b"RKAF" | b"SSFW") {
        return Ok(None);
    }
    let mask = target
        .as_ref()
        .map(|(_, s)| rkdevtool_core::session::firmware_storage_mask(*s));
    let index = rkdevtool_formats::inspect_for_storage(source, mask)
        .await
        .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    if let Some((session, _)) = target {
        session.check_chip(index.chip_code).await?;
    } else if signature == *b"SSFW" && index.loader.is_none() {
        return Err(NativeError::new(
            "needs_loader",
            "No common SSFW RAM Loader; extract the intended storage firmware or start its Loader first",
        ));
    }
    let Some(loader) = index.loader.and_then(|number| index.entries.get(number)) else {
        return Ok(None);
    };
    let bytes = rkdevtool_formats::read_region(
        source,
        loader.source_offset,
        loader.source_length,
        32 * 1024 * 1024,
    )
    .await
    .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    rkdevtool_core::validate_loader(&bytes)?;
    Ok(Some(bytes))
}

async fn geometry(session: &mut Session) -> Result<Geometry> {
    let flash = session.device_mut().flash_info().await?;
    if flash.sectors() == 0 {
        return Err(NativeError::new(
            "needs_loader",
            "Loader has no accessible flash",
        ));
    }
    Ok(Geometry {
        storage: session.device_mut().storage().await?,
        sectors: flash.sectors(),
        block_size: flash.block_size_sectors(),
    })
}

fn same_storage_media(original: StorageIndex, selected: StorageIndex) -> bool {
    original == selected
        || matches!(
            (original, selected),
            (
                StorageIndex::Nand | StorageIndex::MtdBlkNand,
                StorageIndex::Nand | StorageIndex::MtdBlkNand
            ) | (
                StorageIndex::SpiNand | StorageIndex::MtdBlkSpiNand,
                StorageIndex::SpiNand | StorageIndex::MtdBlkSpiNand
            )
        )
}

fn release_reservation(state: &mut State, device_id: &str, owner: &str) {
    if state
        .busy
        .get(device_id)
        .is_some_and(|current| current == owner)
    {
        state.busy.remove(device_id);
    }
}
fn insert_task(
    state: &mut State,
    id: String,
    device_id: &str,
    owner: &str,
    cancellation: CancellationToken,
) -> (TaskSnapshot, CancellationToken) {
    prune_tasks(state);
    let snapshot = TaskSnapshot {
        task_id: id.clone(),
        device_id: device_id.into(),
        state: TaskState::Queued,
        progress: None,
        result: None,
        error: None,
    };
    let (sender, _) = watch::channel(snapshot.clone());
    state.tasks.insert(
        id,
        TaskRecord {
            snapshot: sender,
            cancellation: cancellation.clone(),
            sequence: 0,
            finished: None,
            reservation: owner.into(),
        },
    );
    (snapshot, cancellation)
}
fn prune_tasks(state: &mut State) {
    let mut finished: Vec<_> = state
        .tasks
        .iter()
        .filter_map(|(id, task)| task.finished.map(|at| (id.clone(), at)))
        .collect();
    finished.sort_by_key(|(_, at)| *at);
    let remove = finished.len().saturating_sub(MAX_FINISHED_TASKS);
    for (id, _) in finished.into_iter().take(remove) {
        state.tasks.remove(&id);
        state.keys.retain(|_, (_, task)| *task != id);
    }
}

fn check_cancelled(token: &CancellationToken) -> Result<()> {
    if token.is_cancelled() {
        Err(NativeError::new("cancelled", "Operation cancelled"))
    } else {
        Ok(())
    }
}

/// Resolve the application's established storage labels and 1-based selectors.
/// SPI labels select the MTD block interface, matching Loader GetStorageMedia;
/// raw SPI access requires an explicit RAW-SPI-* name.
pub fn parse_storage(value: &str) -> Result<StorageIndex> {
    Ok(match value.trim().to_ascii_uppercase().as_str() {
        "FLASH" | "NAND" | "1" => StorageIndex::Nand,
        "EMMC" | "2" => StorageIndex::Emmc,
        "SD" | "SD0" | "3" => StorageIndex::Sd0,
        "SD1" | "4" => StorageIndex::Sd1,
        "SPINOR" | "SPI_NOR" | "SPI-NOR" | "NOR" | "MTD-BLK-SPI-NOR" | "5" => {
            StorageIndex::MtdBlkSpiNor
        }
        "SPINAND" | "SPI_NAND" | "SPI-NAND" | "MTD-BLK-SPI-NAND" | "6" => {
            StorageIndex::MtdBlkSpiNand
        }
        "RAW-SPI-NOR" => StorageIndex::SpiNor,
        "RAW-SPI-NAND" => StorageIndex::SpiNand,
        "RAM" | "7" => StorageIndex::Ram,
        "USB" | "MTD-BLK-NAND" | "8" => StorageIndex::MtdBlkNand,
        "SATA" | "9" => StorageIndex::Sata,
        "PCIE" | "10" => StorageIndex::Pcie,
        "UFS" => StorageIndex::Ufs,
        _ => return Err(NativeError::invalid(format!("Unknown storage: {value}"))),
    })
}
fn requested_storages(request: &OperationRequest) -> Result<Vec<StorageIndex>> {
    match request {
        OperationRequest::WriteImage {
            storage: Some(storage),
            ..
        }
        | OperationRequest::SwitchStorage { storage, .. } => Ok(vec![parse_storage(storage)?]),
        OperationRequest::DownloadImages { rows, .. } => rows
            .iter()
            .filter(|row| row.enabled && !row.storage.trim().is_empty())
            .map(|row| parse_storage(&row.storage))
            .collect(),
        _ => Ok(vec![]),
    }
}
fn parse_address(address: &str) -> Result<u64> {
    let address = address.trim();
    let digits = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .unwrap_or(address);
    u64::from_str_radix(digits, 16)
        .map_err(|_| NativeError::invalid(format!("Invalid hexadecimal sector address: {address}")))
}
fn is_loader(name: &str) -> bool {
    name.eq_ignore_ascii_case("loader") || name.eq_ignore_ascii_case("bootloader")
}
async fn validate_request(request: &OperationRequest) -> Result<()> {
    if request.device_id().trim().is_empty() {
        return Err(NativeError::invalid("A device ID is required"));
    }
    requested_storages(request)?;
    match request {
        OperationRequest::WriteImage {
            partition, address, ..
        } if partition.is_some() == address.is_some() => {
            return Err(NativeError::invalid(
                "Choose exactly one partition or sector address",
            ))
        }
        OperationRequest::WriteImage {
            partition: Some(name),
            ..
        } if name.trim().is_empty() => {
            return Err(NativeError::invalid("Partition name cannot be empty"))
        }
        OperationRequest::DownloadImages {
            rows,
            force_by_address,
            ..
        } => {
            let enabled: Vec<_> = rows.iter().filter(|row| row.enabled).collect();
            if enabled.is_empty() {
                return Err(NativeError::invalid("Enable at least one image"));
            }
            if enabled.iter().filter(|row| is_loader(&row.name)).count() > 1 {
                return Err(NativeError::invalid("Only one Loader may be downloaded"));
            }
            for row in enabled {
                if row.name.trim().is_empty() {
                    return Err(NativeError::invalid("Image name cannot be empty"));
                }
                if *force_by_address && !is_loader(&row.name) {
                    parse_address(&row.address)?;
                }
            }
        }
        OperationRequest::Erase {
            partition,
            start,
            count,
            all,
            ..
        } => {
            if usize::from(*all) + usize::from(partition.is_some()) + usize::from(start.is_some())
                != 1
                || (!start.is_some() && count.is_some())
                || *count == Some(0)
            {
                return Err(NativeError::invalid(
                    "Choose all flash, one partition, or a nonempty explicit sector range",
                ));
            }
        }
        OperationRequest::Export { count: Some(0), .. } => {
            return Err(NativeError::invalid("Export range is empty"));
        }
        OperationRequest::Export { path, .. } | OperationRequest::ExportSerialLog { path, .. } => {
            if path.as_os_str().is_empty() {
                return Err(NativeError::invalid("An export destination is required"));
            }
            if tokio::fs::symlink_metadata(path).await.is_ok() {
                return Err(NativeError::invalid("Export destination already exists"));
            }
        }
        _ => {}
    }
    for path in request.input_paths() {
        FileSource::open(path).await?;
    }
    Ok(())
}
async fn fingerprints(
    request: &OperationRequest,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for path in request.input_paths() {
        let mut source = FileSource::open(path).await?;
        let mut digest = Sha256::new();
        let mut bytes = vec![0; 1024 * 1024];
        let mut offset = 0;
        while offset < source.len() {
            if let Some(token) = cancellation {
                check_cancelled(token)?;
            }
            let count = source
                .read_at(offset, &mut bytes)
                .await
                .map_err(|error| NativeError::new("io", error.to_string()))?;
            if count == 0 {
                return Err(NativeError::new(
                    "io",
                    "Input ended before its declared size",
                ));
            }
            digest.update(&bytes[..count]);
            offset += count as u64;
        }
        result.push(format!("{:x}", digest.finalize()));
    }
    Ok(result)
}
async fn prepare_batch(
    session: &mut Session,
    rows: &[ImageRow],
    force: bool,
    verify: bool,
    allow_switch: bool,
    cancellation: &CancellationToken,
) -> Result<Vec<BatchImage>> {
    let mut plans: Vec<BatchImage> = Vec::new();
    let inherited = match rows
        .iter()
        .find(|row| row.enabled && is_loader(&row.name) && !row.storage.trim().is_empty())
    {
        Some(loader) => parse_storage(&loader.storage)?,
        None => session.device_mut().storage().await?,
    };
    let mut images: Vec<_> = rows
        .iter()
        .filter(|row| row.enabled && !is_loader(&row.name))
        .collect();
    if !force {
        // A table applies only to the same medium, regardless of row order.
        images.sort_by_key(|row| !row.name.eq_ignore_ascii_case("parameter"));
    }
    for row in images {
        check_cancelled(cancellation)?;
        let storage = if row.storage.trim().is_empty() {
            inherited
        } else {
            parse_storage(&row.storage)?
        };
        if allow_switch {
            session.switch_storage(storage).await?;
        } else if session.device_mut().storage().await? != storage {
            return Err(NativeError::new(
                "storage_selection_required",
                "Select the requested storage before full preparation",
            ));
        }
        let mut source = FileSource::open(&row.path).await?;
        let target = if force {
            WriteTarget::Lba {
                start_sector: parse_address(&row.address)?,
            }
        } else {
            WriteTarget::Partition {
                name: row.name.clone(),
            }
        };
        let parameter = plans
            .iter()
            .find(|item| item.storage == storage && item.flash.is_parameter());
        let flash = session
            .prepare_image_with_table(
                &mut source,
                WriteImageRequest {
                    name: row.name.clone(),
                    target,
                    verify,
                    reboot: false,
                },
                parameter.map(|item| &item.flash),
            )
            .await?;
        for previous in &plans {
            if storage == previous.storage {
                check_overlap(&previous.flash, &flash)?;
            }
        }
        plans.push(BatchImage {
            storage,
            path: row.path.clone(),
            flash,
        });
    }
    Ok(plans)
}
fn image_request(
    path: &Path,
    partition: Option<&str>,
    address: Option<u64>,
    verify: bool,
    reboot: bool,
) -> Result<WriteImageRequest> {
    let target = match (partition, address) {
        (Some(name), None) => WriteTarget::Partition { name: name.into() },
        (None, Some(start_sector)) => WriteTarget::Lba { start_sector },
        _ => return Err(NativeError::invalid("Choose one image target")),
    };
    Ok(WriteImageRequest {
        name: partition.map(str::to_owned).unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        }),
        target,
        verify,
        reboot,
    })
}
async fn prepare_single(
    session: &mut Session,
    request: &OperationRequest,
) -> Result<Option<ValidatedFlashPlan>> {
    match request {
        OperationRequest::Upgrade {
            path,
            verify,
            no_reboot,
            ..
        } => Ok(Some(
            session
                .prepare_flash(
                    &mut FileSource::open(path).await?,
                    FlashOptions {
                        verify: *verify,
                        no_reboot: *no_reboot,
                    },
                )
                .await?,
        )),
        OperationRequest::WriteImage {
            path,
            partition,
            address,
            verify,
            no_reboot,
            ..
        } => Ok(Some(
            session
                .prepare_image(
                    &mut FileSource::open(path).await?,
                    image_request(path, partition.as_deref(), *address, *verify, !no_reboot)?,
                )
                .await?,
        )),
        OperationRequest::Erase {
            partition,
            start,
            count,
            all,
            ..
        } => {
            erase_range(session, partition.as_deref(), *start, *count, *all).await?;
            Ok(None)
        }
        OperationRequest::Export {
            path, start, count, ..
        } => {
            validate_export(session, path, *start, *count).await?;
            Ok(None)
        }
        _ => Ok(None),
    }
}
async fn erase_range(
    session: &mut Session,
    name: Option<&str>,
    start: Option<u64>,
    count: Option<u64>,
    all: bool,
) -> Result<(u64, Option<u64>)> {
    if let Some(name) = name {
        let range = session.partition_range(name).await?;
        return Ok((range.start_sector, Some(range.sector_count)));
    }
    let sectors = session.device_mut().flash_info().await?.sectors() as u64;
    let (start, count) = if all {
        (0, None)
    } else {
        (
            start.ok_or_else(|| NativeError::invalid("Start sector required"))?,
            count,
        )
    };
    let count = count.unwrap_or_else(|| sectors.saturating_sub(start));
    if count == 0 || start.checked_add(count).is_none_or(|end| end > sectors) {
        return Err(NativeError::invalid("Erase range is outside storage"));
    }
    // Keep whole-flash intent distinct from a sector range: core uses None to
    // select physical block erasure on NAND without direct LBA support.
    Ok((start, if all { None } else { Some(count) }))
}
async fn validate_export(
    session: &mut Session,
    path: &Path,
    start: u64,
    count: Option<u64>,
) -> Result<()> {
    let sectors = session.device_mut().flash_info().await?.sectors() as u64;
    let count = count.unwrap_or_else(|| sectors.saturating_sub(start));
    if count == 0 || start.checked_add(count).is_none_or(|end| end > sectors) {
        return Err(NativeError::invalid("Export range is outside storage"));
    }
    if tokio::fs::symlink_metadata(path).await.is_ok() {
        return Err(NativeError::invalid("Export destination already exists"));
    }
    Ok(())
}
fn check_overlap(left: &ValidatedFlashPlan, right: &ValidatedFlashPlan) -> Result<()> {
    for a in &left.summary().images {
        for b in &right.summary().images {
            if a.overlaps(b) {
                return Err(NativeError::invalid(format!(
                    "Images {} and {} overlap",
                    a.name, b.name
                )));
            }
        }
    }
    Ok(())
}
async fn query_device(session: &mut Session, query: &DeviceQuery) -> Result<Value> {
    let device = session.device_mut();
    Ok(match query {
        DeviceQuery::Info => json!(session.device_info().await?),
        DeviceQuery::Partitions => json!({"partitions":session.partitions().await?}),
        DeviceQuery::Test => {
            device.test_unit_ready().await?;
            json!({"ready":true})
        }
        DeviceQuery::ChipInfo => json!({"chip":device.chip_info().await?.inner()}),
        DeviceQuery::FlashId => json!({"flash_id":device.flash_id().await?.to_str()}),
        DeviceQuery::FlashInfo => {
            let flash = device.flash_info().await?;
            json!({"sectors":flash.sectors(),"block_size_sectors":flash.block_size_sectors(),"size_bytes":flash.size(),"raw":flash.inner()})
        }
        DeviceQuery::Capability => json!({"capability":device.capability().await?.inner()}),
        DeviceQuery::SecureMode => json!({"secure_mode":session.secure_mode().await?}),
        DeviceQuery::Storage => {
            let storage = device.storage().await?;
            json!({"index":u8::from(storage),"name":storage.to_string(),"label":rkdevtool_core::session::storage_name(storage)})
        }
    })
}
