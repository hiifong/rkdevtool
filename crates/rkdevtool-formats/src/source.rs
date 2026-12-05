use crate::{Error, Result};

#[cfg(not(target_arch = "wasm32"))]
pub trait PlatformBound: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> PlatformBound for T {}
#[cfg(target_arch = "wasm32")]
pub trait PlatformBound {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> PlatformBound for T {}

/// A resource with 64-bit offsets; implementations need only buffer the requested range.
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait ByteSource: PlatformBound {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    async fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> Result<usize>;
}

#[derive(Debug, Clone)]
pub struct MemorySource(pub Vec<u8>);

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl ByteSource for MemorySource {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    async fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let offset = usize::try_from(offset)
            .map_err(|_| Error::new("Resource offset exceeds address space"))?;
        let data = self.0.get(offset..).unwrap_or_default();
        let count = buffer.len().min(data.len());
        buffer[..count].copy_from_slice(&data[..count]);
        Ok(count)
    }
}

pub async fn read_exact_at(
    source: &mut (impl ByteSource + ?Sized),
    offset: u64,
    buffer: &mut [u8],
) -> Result<()> {
    let end = offset
        .checked_add(buffer.len() as u64)
        .ok_or_else(|| Error::new("Resource range overflows"))?;
    if end > source.len() {
        return Err(Error::new("Resource range is truncated"));
    }
    let mut done = 0;
    while done < buffer.len() {
        let count = source
            .read_at(offset + done as u64, &mut buffer[done..])
            .await?;
        if count == 0 || count > buffer.len() - done {
            return Err(Error::new("Short resource read"));
        }
        done += count;
    }
    Ok(())
}

/// Small metadata and Loader buffers have an explicit allocation bound.
pub async fn read_region(
    source: &mut (impl ByteSource + ?Sized),
    offset: u64,
    length: u64,
    limit: usize,
) -> Result<Vec<u8>> {
    let length =
        usize::try_from(length).map_err(|_| Error::new("Resource region exceeds address space"))?;
    if length > limit {
        return Err(Error::new(format!(
            "Resource region exceeds the {limit}-byte metadata limit"
        )));
    }
    let mut bytes = vec![0; length];
    read_exact_at(source, offset, &mut bytes).await?;
    Ok(bytes)
}
