use super::MicQueue;
use std::sync::{Arc, Mutex, OnceLock};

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

pub trait AudioStream: Send {
    fn restart(&self, input: Option<String>) -> Result<(), String>;
}

pub trait AudioBackend: Sync {
    fn start(
        &self,
        mic: Arc<MicQueue>,
        devices: Arc<Mutex<Devices>>,
        input: Option<String>,
    ) -> Result<Box<dyn AudioStream>, String>;

    fn list_devices(&self) -> Vec<String>;
}

static BACKEND: OnceLock<&'static dyn AudioBackend> = OnceLock::new();

#[doc(hidden)]
pub fn install_backend(backend: &'static dyn AudioBackend) {
    let _ = BACKEND.set(backend);
}

pub struct AudioIo {
    inner: Box<dyn AudioStream>,
}

impl AudioIo {
    pub fn start(
        mic: Arc<MicQueue>,
        devices: Arc<Mutex<Devices>>,
        input: Option<String>,
    ) -> Result<Self, String> {
        let backend = BACKEND
            .get()
            .ok_or_else(|| "audio backend is unavailable".to_owned())?;
        Ok(Self {
            inner: backend.start(mic, devices, input)?,
        })
    }

    pub fn restart(&self, input: Option<String>) -> Result<(), String> {
        self.inner.restart(input)
    }
}

pub fn list_devices() -> Vec<String> {
    BACKEND
        .get()
        .map(|backend| backend.list_devices())
        .unwrap_or_default()
}
