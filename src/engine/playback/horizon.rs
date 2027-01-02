use super::{OpenRequest, PlaybackFrame, sdk_placement};
use crate::opus::{FRAME, SAMPLE_RATE};
use mod_api::{AudioStreamRef, AudioStreamState, SoundSource, StreamSpec};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_STREAMS: usize = 32;
const MAX_QUEUED: usize = FRAME * 16;
const IDLE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);

struct Channel {
    request: u64,
    stream: Option<AudioStreamRef>,
    queued: VecDeque<i16>,
    placement: super::Placement,
    volume: f32,
    prebuffer_ms: u32,
    ended: bool,
    used: Instant,
}

impl Channel {
    fn new(request: u64, frame: &PlaybackFrame) -> (Self, OpenRequest) {
        (
            Self {
                request,
                stream: None,
                queued: VecDeque::new(),
                placement: frame.placement,
                volume: frame.volume,
                prebuffer_ms: frame.prebuffer_ms,
                ended: false,
                used: Instant::now(),
            },
            OpenRequest {
                id: request,
                spec: stream_spec(frame),
            },
        )
    }

    fn reopen(&mut self, request: u64, frame: &PlaybackFrame) -> OpenRequest {
        if let Some(stream) = self.stream.take() {
            stream.stop();
        }
        self.request = request;
        self.prebuffer_ms = frame.prebuffer_ms;
        OpenRequest {
            id: request,
            spec: stream_spec(frame),
        }
    }

    fn push(&mut self, frame: &PlaybackFrame) {
        self.placement = frame.placement;
        self.volume = frame.volume;
        self.ended = false;
        self.used = Instant::now();
        self.queued.extend(&frame.pcm);
        let excess = self.queued.len().saturating_sub(MAX_QUEUED);
        self.queued.drain(..excess);
        self.flush();
    }

    fn flush(&mut self) {
        let Some(stream) = &self.stream else {
            return;
        };
        stream.set_placement(sdk_placement(self.placement));
        stream.set_volume(self.volume.clamp(0.0, StreamSpec::MAX_VOLUME));
        while !self.queued.is_empty() {
            let accepted = {
                let (samples, _) = self.queued.as_slices();
                stream.push(samples) as usize
            };
            if accepted == 0 {
                break;
            }
            self.queued.drain(..accepted);
        }
    }

    fn stopped(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|stream| stream.state() == AudioStreamState::Stopped)
    }

    fn drained(&self) -> bool {
        self.ended
            && self.queued.is_empty()
            && self
                .stream
                .as_ref()
                .is_some_and(|stream| stream.buffered_ms() == 0)
    }

    fn stop(&self) {
        if let Some(stream) = &self.stream {
            stream.stop();
        }
    }
}

#[derive(Default)]
struct State {
    channels: HashMap<u128, Channel>,
    requests: Vec<OpenRequest>,
    retry: HashMap<u128, Instant>,
    next_request: u64,
}

impl State {
    fn request_id(&mut self) -> u64 {
        self.next_request = self.next_request.wrapping_add(1);
        self.next_request
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.retry.retain(|_, at| now_elapsed(*at) < RETRY);
        let stopped: Vec<u128> = self
            .channels
            .iter()
            .filter_map(|(id, channel)| channel.stopped().then_some(*id))
            .collect();
        for id in stopped {
            self.retry.insert(id, now);
        }
        for channel in self.channels.values_mut() {
            channel.flush();
        }
        self.channels.retain(|_, channel| {
            let keep = !channel.drained() && now - channel.used < IDLE && !channel.stopped();
            if !keep {
                channel.stop();
            }
            keep
        });
    }

    fn push(&mut self, id: u128, frame: &PlaybackFrame) -> bool {
        self.prune();
        if self
            .retry
            .get(&id)
            .is_some_and(|at| now_elapsed(*at) < RETRY)
        {
            return false;
        }
        if !self.channels.contains_key(&id) {
            if self.channels.len() >= MAX_STREAMS {
                return false;
            }
            let request = self.request_id();
            let (channel, open) = Channel::new(request, frame);
            self.channels.insert(id, channel);
            self.requests.push(open);
        }
        if self.channels.get(&id).is_some_and(Channel::stopped) {
            self.channels.remove(&id);
            return false;
        }
        if self
            .channels
            .get(&id)
            .is_some_and(|channel| channel.prebuffer_ms != frame.prebuffer_ms)
        {
            let request = self.request_id();
            let open = self
                .channels
                .get_mut(&id)
                .expect("channel exists")
                .reopen(request, frame);
            self.requests.push(open);
        }
        let channel = self.channels.get_mut(&id).expect("channel exists");
        channel.push(frame);
        !channel.stopped()
    }

    fn complete(&mut self, id: u64, result: Result<AudioStreamRef, String>) {
        let channel_id = self.channels.iter().find_map(|(channel, channel_state)| {
            (channel_state.request == id && channel_state.stream.is_none()).then_some(*channel)
        });
        let Some(channel_id) = channel_id else {
            if let Ok(stream) = result {
                stream.stop();
            }
            return;
        };
        match result {
            Ok(stream) => {
                self.retry.remove(&channel_id);
                let channel = self.channels.get_mut(&channel_id).expect("channel exists");
                channel.stream = Some(stream);
                channel.flush();
            }
            Err(_) => {
                self.channels.remove(&channel_id);
                self.retry.insert(channel_id, Instant::now());
            }
        }
    }

    fn clear(&mut self) {
        for channel in self.channels.values() {
            channel.stop();
        }
        self.channels.clear();
        self.requests.clear();
        self.retry.clear();
    }
}

fn now_elapsed(at: Instant) -> Duration {
    Instant::now().saturating_duration_since(at)
}

fn stream_spec(frame: &PlaybackFrame) -> StreamSpec {
    StreamSpec::new(SAMPLE_RATE, 1, SoundSource::Voice)
        .with_placement(sdk_placement(frame.placement))
        .with_volume(frame.volume.clamp(0.0, StreamSpec::MAX_VOLUME))
        .with_prebuffer_ms(frame.prebuffer_ms)
}

#[derive(Default)]
pub struct HorizonPlayback {
    state: Mutex<State>,
}

impl HorizonPlayback {
    pub fn push(&self, channel: u128, frame: &PlaybackFrame) -> bool {
        self.state.lock().unwrap().push(channel, frame)
    }

    pub fn end(&self, channel: u128) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(channel) = state.channels.get_mut(&channel) else {
            return false;
        };
        channel.ended = true;
        channel.used = Instant::now();
        channel.flush();
        true
    }

    pub fn stop(&self, channel: u128) {
        let mut state = self.state.lock().unwrap();
        if let Some(channel) = state.channels.remove(&channel) {
            channel.stop();
        }
    }

    pub fn clear(&self) {
        self.state.lock().unwrap().clear();
    }

    pub fn open_requests(&self) -> Vec<OpenRequest> {
        let mut state = self.state.lock().unwrap();
        state.prune();
        std::mem::take(&mut state.requests)
    }

    pub fn complete_open(&self, id: u64, result: Result<AudioStreamRef, String>) {
        self.state.lock().unwrap().complete(id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::Placement;
    use mod_api::{AudioStreamSource, StreamPlacement};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct FakeStream {
        samples: Mutex<Vec<i16>>,
        placement: Mutex<Option<StreamPlacement>>,
        volume: Mutex<f32>,
        buffered: AtomicU32,
        stopped: Mutex<bool>,
    }

    impl FakeStream {
        fn new() -> Self {
            Self {
                samples: Mutex::new(Vec::new()),
                placement: Mutex::new(None),
                volume: Mutex::new(1.0),
                buffered: AtomicU32::new(0),
                stopped: Mutex::new(false),
            }
        }
    }

    impl AudioStreamSource for FakeStream {
        fn push(&self, samples: &[i16]) -> u32 {
            if *self.stopped.lock().unwrap() {
                return 0;
            }
            self.samples.lock().unwrap().extend(samples);
            self.buffered.store(20, Ordering::Relaxed);
            samples.len() as u32
        }

        fn set_placement(&self, placement: StreamPlacement) -> bool {
            *self.placement.lock().unwrap() = Some(placement);
            !*self.stopped.lock().unwrap()
        }

        fn set_volume(&self, volume: f32) -> bool {
            *self.volume.lock().unwrap() = volume;
            !*self.stopped.lock().unwrap()
        }

        fn state(&self) -> AudioStreamState {
            if *self.stopped.lock().unwrap() {
                AudioStreamState::Stopped
            } else {
                AudioStreamState::Playing
            }
        }

        fn buffered_ms(&self) -> u32 {
            self.buffered.load(Ordering::Relaxed)
        }

        fn stop(&self) {
            *self.stopped.lock().unwrap() = true;
            self.buffered.store(0, Ordering::Relaxed);
        }
    }

    fn frame(volume: f32) -> PlaybackFrame {
        PlaybackFrame {
            pcm: vec![7; FRAME],
            volume,
            placement: Placement::Flat,
            prebuffer_ms: 60,
        }
    }

    fn open(playback: &HorizonPlayback, channel: u128) -> (Arc<FakeStream>, OpenRequest) {
        assert!(playback.push(channel, &frame(0.75)));
        let request = playback.open_requests().remove(0);
        let stream = Arc::new(FakeStream::new());
        playback.complete_open(request.id, Ok(stream.clone()));
        (stream, request)
    }

    #[test]
    fn opens_mono_voice_stream_and_applies_placement() {
        let playback = HorizonPlayback::default();
        let (stream, request) = open(&playback, 1);
        assert_eq!(request.spec.rate, SAMPLE_RATE);
        assert_eq!(request.spec.channels, 1);
        assert_eq!(request.spec.source, SoundSource::Voice);
        assert_eq!(request.spec.prebuffer_ms, 60);
        assert_eq!(*stream.samples.lock().unwrap(), vec![7; FRAME]);
        assert_eq!(*stream.volume.lock().unwrap(), 0.75);
        assert_eq!(
            *stream.placement.lock().unwrap(),
            Some(StreamPlacement::Flat)
        );

        let mut positioned = frame(1.0);
        positioned.placement = Placement::At {
            position: [1.0, 64.0, 2.0],
            range: 48.0,
        };
        assert!(playback.push(1, &positioned));
        assert_eq!(
            *stream.placement.lock().unwrap(),
            Some(StreamPlacement::At {
                position: [1.0, 64.0, 2.0],
                range: 48.0,
            })
        );
    }

    #[test]
    fn prebuffer_change_reopens_and_stops_the_old_stream() {
        let playback = HorizonPlayback::default();
        let (stream, _) = open(&playback, 1);
        let mut changed = frame(1.0);
        changed.prebuffer_ms = 160;
        assert!(playback.push(1, &changed));
        assert!(*stream.stopped.lock().unwrap());
        let request = playback.open_requests().remove(0);
        assert_eq!(request.spec.prebuffer_ms, 160);
        let replacement = Arc::new(FakeStream::new());
        playback.complete_open(request.id, Ok(replacement.clone()));
        assert_eq!(replacement.samples.lock().unwrap().len(), FRAME);
    }

    #[test]
    fn the_thirty_third_source_waits_for_a_free_stream() {
        let playback = HorizonPlayback::default();
        for channel in 0..MAX_STREAMS as u128 {
            assert!(playback.push(channel, &frame(1.0)));
        }
        assert!(!playback.push(MAX_STREAMS as u128, &frame(1.0)));
        assert_eq!(playback.open_requests().len(), MAX_STREAMS);
    }

    #[test]
    fn clear_stops_open_streams_and_cancels_pending_opens() {
        let playback = HorizonPlayback::default();
        let (stream, _) = open(&playback, 1);
        assert!(playback.push(2, &frame(1.0)));
        let pending = playback.open_requests().remove(0);
        playback.clear();
        assert!(*stream.stopped.lock().unwrap());

        let late = Arc::new(FakeStream::new());
        playback.complete_open(pending.id, Ok(late.clone()));
        assert!(*late.stopped.lock().unwrap());
        assert!(playback.open_requests().is_empty());
    }

    #[test]
    fn a_stopped_stream_waits_before_reopening() {
        let playback = HorizonPlayback::default();
        let (stream, _) = open(&playback, 1);
        *stream.stopped.lock().unwrap() = true;

        assert!(!playback.push(1, &frame(1.0)));
        assert!(playback.open_requests().is_empty());
    }
}
