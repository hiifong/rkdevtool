use rkdevtool_native::disk::{DiskEvent, PhysicalDisk, PreparedDisk};
use rkdevtool_native::{
    DeviceDescriptor, NativeError, OperationRequest, PreparedOperation, TaskEvent, TaskSnapshot,
};
use schemars::JsonSchema;

#[allow(dead_code)]
#[derive(JsonSchema)]
struct Contract {
    operation_request: OperationRequest,
    prepared_operation: PreparedOperation,
    task_snapshot: TaskSnapshot,
    task_event: TaskEvent,
    device: DeviceDescriptor,
    error: NativeError,
    disk_event: DiskEvent,
    physical_disk: PhysicalDisk,
    prepared_disk: PreparedDisk,
}

fn main() {
    println!(
        "{}",
        serde_json::to_string_pretty(&schemars::schema_for!(Contract)).expect("schema serializes")
    );
}
