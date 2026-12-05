use crate::{Error, PlatformBound};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationEvent {
    pub sequence: u64,
    pub stage: String,
    pub target: Option<String>,
    pub completed: u64,
    pub total: Option<u64>,
    pub message: String,
    pub error: Option<Error>,
}

pub trait EventSink: PlatformBound {
    fn emit(&mut self, event: OperationEvent);
}
impl<F: FnMut(OperationEvent) + PlatformBound> EventSink for F {
    fn emit(&mut self, event: OperationEvent) {
        self(event);
    }
}
