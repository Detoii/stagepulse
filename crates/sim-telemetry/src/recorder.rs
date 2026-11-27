//! Binary `.simrec` session recorder and replayer for offline DSP & trigger tuning.
//!
//! Format: 8-byte magic `b"STGPULSE"`, `u32 LE` version (1), followed by frames:
//! `[timestamp_ms: u64 LE][payload_len: u32 LE][raw_bytes...]`.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use thiserror::Error;

const MAGIC: &[u8; 8] = b"STGPULSE";
const VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid .simrec file header")]
    InvalidHeader,
}

pub struct SimRecWriter {
    writer: BufWriter<File>,
}

impl SimRecWriter {
    pub fn create(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        let mut writer = BufWriter::new(File::create(path)?);
        writer.write_all(MAGIC)?;
        writer.write_all(&VERSION.to_le_bytes())?;
        Ok(Self { writer })
    }

    pub fn write_frame(&mut self, timestamp_ms: u64, payload: &[u8]) -> Result<(), RecorderError> {
        self.writer.write_all(&timestamp_ms.to_le_bytes())?;
        self.writer
            .write_all(&(payload.len() as u32).to_le_bytes())?;
        self.writer.write_all(payload)?;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), RecorderError> {
        self.writer.flush()?;
        Ok(())
    }
}

pub struct SimRecFrame {
    pub timestamp_ms: u64,
    pub payload: Vec<u8>,
}

pub struct SimRecReader {
    reader: BufReader<File>,
}

impl SimRecReader {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        let mut reader = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        reader.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(RecorderError::InvalidHeader);
        }
        let mut ver = [0u8; 4];
        reader.read_exact(&mut ver)?;
        if u32::from_le_bytes(ver) != VERSION {
            return Err(RecorderError::InvalidHeader);
        }
        Ok(Self { reader })
    }

    pub fn read_all(mut self) -> Result<Vec<SimRecFrame>, RecorderError> {
        let mut frames = Vec::new();
        loop {
            let mut ts_buf = [0u8; 8];
            match self.reader.read_exact(&mut ts_buf) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(RecorderError::Io(e)),
            }
            let mut len_buf = [0u8; 4];
            self.reader.read_exact(&mut len_buf)?;
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut payload = vec![0u8; len];
            self.reader.read_exact(&mut payload)?;
            frames.push(SimRecFrame {
                timestamp_ms: u64::from_le_bytes(ts_buf),
                payload,
            });
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simrec_roundtrip() {
        let path = std::env::temp_dir().join("stagepulse_test_roundtrip.simrec");
        {
            let mut w = SimRecWriter::create(&path).unwrap();
            w.write_frame(100, &[1, 2, 3, 4]).unwrap();
            w.write_frame(116, &[9, 8, 7]).unwrap();
            w.flush().unwrap();
        }
        let frames = SimRecReader::open(&path).unwrap().read_all().unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].timestamp_ms, 100);
        assert_eq!(frames[0].payload, vec![1, 2, 3, 4]);
        assert_eq!(frames[1].timestamp_ms, 116);
        assert_eq!(frames[1].payload, vec![9, 8, 7]);
    }
}
