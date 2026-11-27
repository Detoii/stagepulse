//! Legacy DSX protocol 2 UDP client (`127.0.0.1:6969`).
//!
//! Uses modern DSX v3.1+ trigger modes (`20..=26`) and avoids the DualSenseY v2 WAV-loop
//! deadlock instructions (`type=20/21`) completely.

use crate::{
    DEFAULT_MOD_ID, DsxError,
    models::{Instruction, Packet, ServerResponse, build_reset, build_status},
};
use std::net::UdpSocket;
use std::time::Duration;

pub struct DsxLegacyUdpClient {
    socket: UdpSocket,
    target: String,
    pub mod_id: String,
}

impl DsxLegacyUdpClient {
    pub fn new(host: &str, port: u16) -> Result<Self, DsxError> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.set_read_timeout(Some(Duration::from_millis(60)))?;
        Ok(Self {
            socket,
            target: format!("{host}:{port}"),
            mod_id: DEFAULT_MOD_ID.to_string(),
        })
    }

    pub fn send_instructions(
        &self,
        instructions: Vec<Instruction>,
    ) -> Result<Option<ServerResponse>, DsxError> {
        let packet = Packet {
            mod_id: Some(self.mod_id.clone()),
            app_id: None,
            instructions,
        };
        let payload = serde_json::to_vec(&packet)?;
        self.socket.send_to(&payload, &self.target)?;

        let mut buf = [0u8; 8192];
        match self.socket.recv_from(&mut buf) {
            Ok((n, _)) => Ok(serde_json::from_slice(&buf[..n]).ok()),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(None)
            }
            Err(e) => Err(DsxError::Io(e)),
        }
    }

    pub fn get_status(&self) -> Result<Option<ServerResponse>, DsxError> {
        self.send_instructions(vec![build_status()])
    }

    pub fn reset_to_user_settings(&self, controller_index: i32) -> Result<(), DsxError> {
        let _ = self.send_instructions(vec![build_reset(controller_index)])?;
        Ok(())
    }
}
