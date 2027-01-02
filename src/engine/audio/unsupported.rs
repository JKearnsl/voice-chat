use super::MicQueue;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Devices {
    pub input: Result<String, String>,
}

impl Devices {
    pub fn input_pending(&self) -> bool {
        matches!(&self.input, Err(error) if error == "not open")
    }
}

impl Default for Devices {
    fn default() -> Self {
        Self {
            input: Err("not open".into()),
        }
    }
}

pub struct AudioIo;

impl AudioIo {
    pub fn start(
        _mic: Arc<MicQueue>,
        _devices: Arc<Mutex<Devices>>,
        _input: Option<String>,
    ) -> Result<Self, String> {
        Err("audio input is unavailable on wasm".into())
    }

    pub fn restart(&self, _input: Option<String>) -> Result<(), String> {
        Err("audio input is unavailable on wasm".into())
    }
}

pub fn list_devices() -> Vec<String> {
    Vec::new()
}
