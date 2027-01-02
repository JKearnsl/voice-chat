use mod_api::{AudioStreamRef, StreamPlacement, StreamSpec};

mod horizon;
use horizon::HorizonPlayback;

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
    pub volume: f32,
    pub placement: Placement,
    pub prebuffer_ms: u32,
}

pub trait Playback: Send + Sync {
    fn push(&self, channel: u128, frame: PlaybackFrame);
    fn end(&self, channel: u128);
    fn stop(&self, channel: u128);
    fn clear(&self);
}

#[derive(Default)]
pub struct PlaybackRouter {
    horizon: HorizonPlayback,
}

impl PlaybackRouter {
    pub fn new() -> Self {
        Self::default()
    }

    fn open_requests(&self) -> Vec<OpenRequest> {
        self.horizon.open_requests()
    }

    fn complete_open(&self, id: u64, result: Result<AudioStreamRef, String>) {
        self.horizon.complete_open(id, result);
    }
}

impl Playback for PlaybackRouter {
    fn push(&self, channel: u128, frame: PlaybackFrame) {
        self.horizon.push(channel, &frame);
    }

    fn end(&self, channel: u128) {
        self.horizon.end(channel);
    }

    fn stop(&self, channel: u128) {
        self.horizon.stop(channel);
    }

    fn clear(&self) {
        self.horizon.clear();
    }
}

pub(crate) fn sdk_placement(placement: Placement) -> StreamPlacement {
    match placement {
        Placement::Flat => StreamPlacement::Flat,
        Placement::At { position, range } => StreamPlacement::At { position, range },
    }
}

pub fn open_requests() -> Vec<OpenRequest> {
    super::voice::voice().playback.open_requests()
}

pub fn complete_open(id: u64, result: Result<AudioStreamRef, String>) {
    super::voice::voice().playback.complete_open(id, result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opus::FRAME;

    fn frame(volume: f32) -> PlaybackFrame {
        PlaybackFrame {
            pcm: vec![100; FRAME],
            volume,
            placement: Placement::Flat,
            prebuffer_ms: 60,
        }
    }

    #[test]
    fn every_source_uses_horizon_and_volume_is_capped() {
        let router = PlaybackRouter::new();
        router.push(1, frame(1.0));
        router.push(2, frame(2.5));

        let requests = router.open_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].spec.volume, 1.0);
        assert_eq!(requests[1].spec.volume, StreamSpec::MAX_VOLUME);
    }
}
