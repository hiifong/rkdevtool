//! Browser resources keep firmware bytes outside the WASM linear memory until a
//! bounded read is requested. Blob sizes and slice coordinates are JS numbers.

use js_sys::Uint8Array;
use rkdevtool_core::{ByteSink, ByteSource, Error};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::Blob;

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MAX_READ: usize = 1024 * 1024;

pub(crate) fn integer(value: f64, name: &str) -> rkdevtool_core::Result<u64> {
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > MAX_SAFE_INTEGER {
        return Err(Error::invalid(format!(
            "{name} must be a nonnegative safe integer"
        )));
    }
    Ok(value as u64)
}

pub(crate) fn optional_integer(value: &JsValue, name: &str) -> rkdevtool_core::Result<Option<u64>> {
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    value
        .as_f64()
        .ok_or_else(|| Error::invalid(format!("{name} must be a number or null")))
        .and_then(|value| integer(value, name))
        .map(Some)
}

pub struct BlobSource {
    blob: Blob,
    size: u64,
}
impl BlobSource {
    pub fn new(blob: Blob) -> rkdevtool_core::Result<Self> {
        let size = integer(blob.size(), "Blob size")?;
        if size == 0 {
            return Err(Error::invalid("Input Blob is empty"));
        }
        Ok(Self { blob, size })
    }
}

#[async_trait::async_trait(?Send)]
impl ByteSource for BlobSource {
    fn len(&self) -> u64 {
        self.size
    }
    async fn read_at(
        &mut self,
        offset: u64,
        buffer: &mut [u8],
    ) -> rkdevtool_formats::Result<usize> {
        if offset >= self.size || buffer.is_empty() {
            return Ok(0);
        }
        let count = (self.size - offset).min(buffer.len().min(MAX_READ) as u64) as usize;
        let slice = self
            .blob
            .slice_with_f64_and_f64(offset as f64, (offset + count as u64) as f64)
            .map_err(|error| {
                rkdevtool_formats::Error::new(super::transport::bridge_error(error).message)
            })?;
        let array = JsFuture::from(slice.array_buffer())
            .await
            .map_err(|error| {
                rkdevtool_formats::Error::new(super::transport::bridge_error(error).message)
            })?;
        let bytes = Uint8Array::new(&array);
        if bytes.length() as usize != count {
            return Err(rkdevtool_formats::Error::new("Blob returned a short slice"));
        }
        bytes.copy_to(&mut buffer[..count]);
        Ok(count)
    }
}

pub struct BrowserSink {
    pub bridge: JsValue,
}
#[async_trait::async_trait(?Send)]
impl ByteSink for BrowserSink {
    async fn write(&mut self, bytes: &[u8]) -> rkdevtool_core::Result<()> {
        super::transport::invoke(&self.bridge, "write", &[Uint8Array::from(bytes).into()]).await?;
        Ok(())
    }
}
