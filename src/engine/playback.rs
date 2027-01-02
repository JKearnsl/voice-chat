use crate::mix::{Frame, Mixer};
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
mod horizon;
#[cfg(not(target_arch = "wasm32"))]
use horizon::HorizonPlayback;
#[cfg(not(target_arch = "wasm32"))]
use mod_api::StreamPlacement;
use mod_api::{AudioStreamRef, StreamSpec};

pub struct OpenRequest {
    pub id: u64,
    pub spec: StreamSpec,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    Flat,
    At { position: [f64; 3], range: f32 },
}

pub struct PlaybackFrame {
    pub pcm: Vec<i16>,
    pub gain: [f32; 2],
    pub volume: f32,
    pub placement: Placement,
    pub prebuffer_ms: u32,
}

impl PlaybackFrame {
    fn mixed(self) -> Frame {
        Frame {
            pcm: self
                .pcm
                .into_iter()
                .map(|sample| f32::from(sample) / 32768.0)
                .collect(),
            gain: self.gain,
        }
    }
}

pub trait Playback: Send + Sync {
    fn push(&self, channel: u128, frame: PlaybackFrame);
    fn end(&self, channel: u128);
    fn stop(&self, channel: u128);
    fn clear(&self);
}

pub struct PlaybackRouter {
    mixer: Arc<Mutex<Mixer>>,
    output_device: Mutex<Option<String>>,
    #[cfg(not(target_arch = "wasm32"))]
    horizon: HorizonPlayback,
}

impl PlaybackRouter {
    pub fn new(mixer: Arc<Mutex<Mixer>>) -> Self {
        Self {
            mixer,
            output_device: Mutex::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            horizon: HorizonPlayback::default(),
        }
    }

    pub fn set_output_device(&self, device: Option<String>) {
        let mut current = self.output_device.lock().unwrap();
        if *current == device {
            return;
        }
        *current = device;
        #[cfg(not(target_arch = "wasm32"))]
        self.horizon.clear();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_requests(&self) -> Vec<OpenRequest> {
        self.horizon.open_requests()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn complete_open(&self, id: u64, result: Result<AudioStreamRef, String>) {
        self.horizon.complete_open(id, result);
    }
}

impl Playback for PlaybackRouter {
    fn push(&self, channel: u128, frame: PlaybackFrame) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let default_device = self.output_device.lock().unwrap().is_none();
            if default_device
                && frame.volume <= mod_api::StreamSpec::MAX_VOLUME
                && self.horizon.push(channel, &frame)
            {
                self.mixer.lock().unwrap().stop(channel);
                return;
            }
            self.horizon.stop(channel);
        }
        self.mixer.lock().unwrap().push(channel, frame.mixed());
    }

    fn end(&self, channel: u128) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.horizon.end(channel) {
            self.mixer.lock().unwrap().stop(channel);
            return;
        }
        self.mixer.lock().unwrap().end(channel);
    }

    fn stop(&self, channel: u128) {
        #[cfg(not(target_arch = "wasm32"))]
        self.horizon.stop(channel);
        self.mixer.lock().unwrap().stop(channel);
    }

    fn clear(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.horizon.clear();
        self.mixer.lock().unwrap().clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sdk_placement(placement: Placement) -> StreamPlacement {
    match placement {
        Placement::Flat => StreamPlacement::Flat,
        Placement::At { position, range } => StreamPlacement::At { position, range },
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn open_requests() -> Vec<OpenRequest> {
    super::voice::voice().playback.open_requests()
}

#[cfg(target_arch = "wasm32")]
pub fn open_requests() -> Vec<OpenRequest> {
    Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn complete_open(id: u64, result: Result<AudioStreamRef, String>) {
    super::voice::voice().playback.complete_open(id, result);
}

#[cfg(target_arch = "wasm32")]
pub fn complete_open(_id: u64, _result: Result<AudioStreamRef, String>) {}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::opus::FRAME;

    fn frame(volume: f32) -> PlaybackFrame {
        PlaybackFrame {
            pcm: vec![100; FRAME],
            gain: [volume, volume],
            volume,
            placement: Placement::Flat,
            prebuffer_ms: 60,
        }
    }

    #[test]
    fn unsupported_volume_and_explicit_output_use_cpal() {
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let router = PlaybackRouter::new(mixer.clone());

        router.push(1, frame(1.0));
        assert_eq!(mixer.lock().unwrap().voices(), 0);
        assert_eq!(router.open_requests().len(), 1);

        router.push(2, frame(2.5));
        assert_eq!(mixer.lock().unwrap().voices(), 1);

        router.set_output_device(Some("USB speakers".into()));
        router.push(3, frame(1.0));
        assert_eq!(mixer.lock().unwrap().voices(), 2);
        assert!(router.open_requests().is_empty());
    }

    #[test]
    fn returning_to_default_output_moves_the_source_back_to_horizon() {
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let router = PlaybackRouter::new(mixer.clone());
        router.set_output_device(Some("USB speakers".into()));
        router.push(1, frame(1.0));
        assert_eq!(mixer.lock().unwrap().voices(), 1);

        router.set_output_device(None);
        router.push(1, frame(1.0));
        assert_eq!(mixer.lock().unwrap().voices(), 0);
        assert_eq!(router.open_requests().len(), 1);
    }
}
