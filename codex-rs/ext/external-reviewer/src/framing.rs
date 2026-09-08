//! Bounded length-prefixed framing for the reviewer protocol.
//!
//! Frames are a big-endian u32 byte length followed by that many UTF-8 JSON
//! bytes. The length is validated against the caller's bound before any
//! allocation for the payload.

use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum FrameError {
    #[error("frame length {length} exceeds bound {max}")]
    Oversized { length: usize, max: usize },
    #[error("unexpected end of stream mid-frame")]
    Truncated,
    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for FrameError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Writes one length-prefixed frame. Callers must have already enforced the
/// size bound while serializing; this asserts it defensively.
pub async fn write_frame<W>(writer: &mut W, payload: &[u8], max: usize) -> Result<(), FrameError>
where
    W: AsyncWriteExt + Unpin,
{
    if payload.len() > max {
        return Err(FrameError::Oversized {
            length: payload.len(),
            max,
        });
    }
    let length = u32::try_from(payload.len())
        .map_err(|_| FrameError::Oversized {
            length: payload.len(),
            max,
        })?
        .to_be_bytes();
    writer.write_all(&length).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one length-prefixed frame. Returns `Ok(None)` on a clean close
/// before any bytes; a close mid-frame is an error.
pub async fn read_frame<R>(reader: &mut R, max: usize) -> Result<Option<Vec<u8>>, FrameError>
where
    R: AsyncReadExt + Unpin,
{
    let mut length_bytes = [0u8; 4];
    match reader.read_exact(&mut length_bytes).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_be_bytes(length_bytes) as usize;
    if length > max {
        return Err(FrameError::Oversized { length, max });
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Truncated
        } else {
            FrameError::Io(error.to_string())
        }
    })?;
    Ok(Some(payload))
}

#[cfg(test)]
#[path = "framing_tests.rs"]
mod tests;
