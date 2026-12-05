//! The protocol adapter depends on application operations, not USB handles. This
//! port also allows protocol lifecycle tests without attached hardware.
use rkdevtool_native::{
    CancellationToken, DeviceDescriptor, NativeService, OperationRequest, PreparedOperation,
    Result, TaskEvent, TaskSnapshot,
};
use serde_json::Value;
use std::path::Path;
use tokio::sync::broadcast;

#[async_trait::async_trait]
pub(crate) trait Backend: Send + Sync {
    async fn list_devices(&self) -> Result<Vec<DeviceDescriptor>>;
    async fn inspect_firmware(&self, path: &Path) -> Result<Value>;
    async fn prepare(&self, request: OperationRequest) -> Result<PreparedOperation>;
    async fn start(
        &self,
        request: OperationRequest,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot>;
    async fn start_plan(
        &self,
        plan: &str,
        key: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot>;
    fn get_task(&self, id: &str) -> Result<TaskSnapshot>;
    fn cancel_task(&self, id: &str) -> Result<TaskSnapshot>;
    async fn wait_task(&self, id: &str) -> Result<TaskSnapshot>;
    fn subscribe(&self) -> broadcast::Receiver<TaskEvent>;
}

#[async_trait::async_trait]
impl Backend for NativeService {
    async fn list_devices(&self) -> Result<Vec<DeviceDescriptor>> {
        NativeService::list_devices(self).await
    }
    async fn inspect_firmware(&self, path: &Path) -> Result<Value> {
        NativeService::inspect_firmware(self, path).await
    }
    async fn prepare(&self, request: OperationRequest) -> Result<PreparedOperation> {
        NativeService::prepare(self, request).await
    }
    async fn start(
        &self,
        request: OperationRequest,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot> {
        NativeService::start_with_cancellation(self, request, cancellation).await
    }
    async fn start_plan(
        &self,
        plan: &str,
        key: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<TaskSnapshot> {
        NativeService::start_plan_with_cancellation(self, plan, key, cancellation).await
    }
    fn get_task(&self, id: &str) -> Result<TaskSnapshot> {
        NativeService::get_task(self, id)
    }
    fn cancel_task(&self, id: &str) -> Result<TaskSnapshot> {
        NativeService::cancel_task(self, id)
    }
    async fn wait_task(&self, id: &str) -> Result<TaskSnapshot> {
        NativeService::wait_task(self, id).await
    }
    fn subscribe(&self) -> broadcast::Receiver<TaskEvent> {
        NativeService::subscribe(self)
    }
}
