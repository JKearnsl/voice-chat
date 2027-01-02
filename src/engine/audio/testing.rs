use super::MicQueue;
use super::processing::MicProcessor;
use crate::net::Shared;
use crate::opus::{FRAME, SAMPLE_RATE};
use crate::playback::{Placement, Playback, PlaybackFrame};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const MIC_CHANNEL: u128 = u128::MAX;
pub(crate) const SPEAKER_CHANNEL: u128 = u128::MAX - 1;
pub(crate) const SPEAKER_DURATION: Duration = Duration::from_millis(400);

pub(crate) struct MicTest {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    mic: Arc<MicQueue>,
    playback: Arc<dyn Playback>,
}

impl MicTest {
    pub(crate) fn start(
        shared: Arc<Shared>,
        mic: Arc<MicQueue>,
        playback: Arc<dyn Playback>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let test_mic = mic.clone();
        let test_playback = playback.clone();
        mic.start_test();
        let worker = std::thread::Builder::new()
            .name("voice_chat-mic-test".into())
            .spawn(move || {
                let mut processor = MicProcessor::new();
                while !flag.load(Ordering::Relaxed) {
                    let Some(samples) = test_mic.test_frame() else {
                        continue;
                    };
                    let controls = shared.controls.lock().unwrap().clone();
                    let processed = processor.process(
                        &samples,
                        controls.mic_gain,
                        controls.auto_gain,
                        controls.noise_suppression,
                        controls.activation == crate::Activation::Speech,
                    );
                    shared
                        .mic_level
                        .store(processed.level_db.to_bits(), Ordering::Relaxed);
                    shared.mic_speech.store(
                        processed.speech.unwrap_or_default().to_bits(),
                        Ordering::Relaxed,
                    );
                    test_playback.push(
                        MIC_CHANNEL,
                        PlaybackFrame {
                            pcm: processed.pcm.to_vec(),
                            volume: 1.0,
                            placement: Placement::Flat,
                            prebuffer_ms: controls.output_buffer as u32 * 20,
                        },
                    );
                }
            })
            .map_err(|e| {
                mic.stop_test();
                format!("starting microphone test: {e}")
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
            mic,
            playback,
        })
    }
}

impl Drop for MicTest {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.mic.stop_test();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.playback.stop(MIC_CHANNEL);
    }
}

pub(crate) fn speaker_frames() -> Vec<PlaybackFrame> {
    let total = SPEAKER_DURATION.as_secs_f32() * SAMPLE_RATE as f32;
    (0..total as usize / FRAME)
        .map(|frame| {
            let pcm = (0..FRAME)
                .map(|index| {
                    let offset = (frame * FRAME + index) as f32;
                    let envelope = (offset / 96.0).min((total - offset) / 96.0).clamp(0.0, 1.0);
                    let sample = (offset * 660.0 * std::f32::consts::TAU / SAMPLE_RATE as f32)
                        .sin()
                        * 0.2
                        * envelope;
                    (sample * 32767.0) as i16
                })
                .collect();
            PlaybackFrame {
                pcm,
                volume: 1.0,
                placement: Placement::Flat,
                prebuffer_ms: 60,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Activation, Mode};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct PlaybackProbe {
        pushes: AtomicUsize,
        stopped: AtomicBool,
    }

    impl Playback for PlaybackProbe {
        fn push(&self, _channel: u128, _frame: PlaybackFrame) {
            self.pushes.fetch_add(1, Ordering::Relaxed);
        }

        fn end(&self, _channel: u128) {}

        fn stop(&self, _channel: u128) {
            self.stopped.store(true, Ordering::Relaxed);
        }

        fn clear(&self) {}
    }

    #[test]
    fn microphone_test_has_an_independent_bounded_queue() {
        let mic = MicQueue::default();
        mic.start_test();
        mic.push(&[0.25; FRAME]);
        assert_eq!(mic.samples.lock().unwrap().len(), FRAME);
        assert_eq!(mic.test_frame().unwrap(), vec![0.25; FRAME]);
        mic.stop_test();
        mic.push(&[0.5; FRAME]);
        assert!(mic.test_frame().is_none());
    }

    #[test]
    fn microphone_test_processes_audio_and_stops_on_drop() {
        let shared = Arc::new(Shared::default());
        {
            let mut controls = shared.controls.lock().unwrap();
            controls.mode = Mode::PushToTalk;
            controls.activation = Activation::Threshold;
        }
        let mic = Arc::new(MicQueue::default());
        let playback = Arc::new(PlaybackProbe::default());
        let test = MicTest::start(shared, mic.clone(), playback.clone()).unwrap();
        mic.push(&[0.5; FRAME]);
        for _ in 0..50 {
            if playback.pushes.load(Ordering::Relaxed) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(playback.pushes.load(Ordering::Relaxed) > 0);
        drop(test);
        assert!(playback.stopped.load(Ordering::Relaxed));
        mic.push(&[0.5; FRAME]);
        assert!(mic.test_frame().is_none());
    }

    #[test]
    fn speaker_test_is_a_short_finite_tone() {
        let frames = speaker_frames();
        assert_eq!(frames.len(), 20);
        assert!(frames.iter().all(|frame| frame.pcm.len() == FRAME));
        assert_eq!(frames[0].pcm[0], 0);
        assert!(frames.last().unwrap().pcm[FRAME - 1].abs() < 328);
    }
}
