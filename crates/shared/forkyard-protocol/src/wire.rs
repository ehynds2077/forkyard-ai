//! Length-prefixed JSON, the framing every connection between processes uses.
use anyhow::{Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::io::{Read, Write};

pub const MAX_FRAME: u64 = 64 * 1024 * 1024;

pub fn write_frame(writer: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let mut bytes = vec![0; 8];
    serde_json::to_writer(&mut bytes, value)?;
    let length = (bytes.len() - 8) as u64;
    ensure!(
        length <= MAX_FRAME,
        "Backend response exceeds the frame limit"
    );
    bytes[..8].copy_from_slice(&length.to_be_bytes());
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}
pub fn read_frame<T: DeserializeOwned>(reader: &mut impl Read) -> Result<T> {
    let mut length = [0; 8];
    reader.read_exact(&mut length)?;
    let length = u64::from_be_bytes(length);
    ensure!(length <= MAX_FRAME, "Backend frame exceeds the size limit");
    let mut bytes = vec![0; length as usize];
    reader.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
