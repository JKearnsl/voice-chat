//! CPAL microphone capture; playback belongs to Horizon audio streams.
use super::{AudioBackend, AudioStream, Devices, MicQueue, install_backend};
use crate::engine::mix::Resampler;
use crate::engine::opus::SAMPLE_RATE;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, mpsc};
use std::time::{Duration, Instant};

static BACKEND: CpalBackend = CpalBackend;
static INSTALL: Once = Once::new();

pub(super) fn install() {
    INSTALL.call_once(|| install_backend(&BACKEND));
}

struct CpalBackend;

struct CpalAudio {
    stop: Arc<AtomicBool>,
    restart: mpsc::Sender<Option<String>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl CpalAudio {
    pub fn start(
        mic: Arc<MicQueue>,
        devices: Arc<Mutex<Devices>>,
        input: Option<String>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (restart, commands) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("voice_chat-audio".into())
            .spawn(move || {
                let host = cpal::default_host();
                let mut choice = input;
                let (mut input, mut active) = open_stream(&host, &choice, &mic);
                if !flag.load(Ordering::Relaxed) {
                    *devices.lock().unwrap() = active.clone();
                }
                let mut scanned = Instant::now();
                while !flag.load(Ordering::Relaxed) {
                    let command = commands.recv_timeout(Duration::from_millis(50));
                    if matches!(command, Err(mpsc::RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    let restart = command.is_ok();
                    if let Ok(new) = command {
                        choice = new;
                    }
                    let scan = scanned.elapsed() >= Duration::from_secs(2);
                    let rescan = scan && devices_changed(&host, &choice, &active);
                    if restart || rescan {
                        drop(input);
                        mic.clear();
                        (input, active) = open_stream(&host, &choice, &mic);
                        if !flag.load(Ordering::Relaxed) {
                            *devices.lock().unwrap() = active.clone();
                        }
                    }
                    if restart || scan {
                        scanned = Instant::now();
                    }
                }
                drop(input);
                mic.clear();
            })
            .map_err(|e| format!("starting audio thread: {e}"))?;
        Ok(Self {
            stop,
            restart,
            worker: Some(worker),
        })
    }

    pub fn restart(&self, input: Option<String>) -> Result<(), String> {
        self.restart
            .send(input)
            .map_err(|_| "audio thread stopped".into())
    }
}

impl AudioStream for CpalAudio {
    fn restart(&self, input: Option<String>) -> Result<(), String> {
        self.restart(input)
    }
}

impl AudioBackend for CpalBackend {
    fn start(
        &self,
        mic: Arc<MicQueue>,
        devices: Arc<Mutex<Devices>>,
        input: Option<String>,
    ) -> Result<Box<dyn AudioStream>, String> {
        CpalAudio::start(mic, devices, input).map(|audio| Box::new(audio) as Box<dyn AudioStream>)
    }

    fn list_devices(&self) -> Vec<String> {
        scan_devices()
    }
}

impl Drop for CpalAudio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn open_stream(
    host: &cpal::Host,
    choice: &Option<String>,
    mic: &Arc<MicQueue>,
) -> (Option<Stream>, Devices) {
    let (input, in_info) = match pick_device(host, choice)
        .ok_or_else(|| "no microphone".into())
        .and_then(|d| open_input(&d, mic.clone()))
    {
        Ok((stream, name)) => (Some(stream), Ok(name)),
        Err(e) => (None, Err(e)),
    };
    (input, Devices { input: in_info })
}

fn devices_changed(host: &cpal::Host, choice: &Option<String>, active: &Devices) -> bool {
    if active.input.is_err() {
        return true;
    }
    let names = host
        .input_devices()
        .ok()
        .map(|devices| devices.filter_map(|d| d.name().ok()).collect::<Vec<_>>());
    let Some(names) = names else { return false };
    if let Some(requested) = choice {
        return !names.contains(requested);
    }
    let default = host.default_input_device().and_then(|d| d.name().ok());
    active.input.as_ref().ok() != default.as_ref()
}

/// The device's config at 48 kHz when it has one, else its own rate.
fn choose(
    configs: Vec<cpal::SupportedStreamConfigRange>,
    default: Option<SupportedStreamConfig>,
) -> Option<SupportedStreamConfig> {
    let usable = |f: SampleFormat| {
        matches!(
            f,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32 | SampleFormat::U16
        )
    };
    let at_48k = |c: &cpal::SupportedStreamConfigRange| {
        c.min_sample_rate().0 <= SAMPLE_RATE
            && SAMPLE_RATE <= c.max_sample_rate().0
            && usable(c.sample_format())
    };
    let mut best: Vec<_> = configs.into_iter().filter(at_48k).collect();
    best.sort_by_key(|c| (c.channels(), c.sample_format() != SampleFormat::F32));
    best.into_iter()
        .next()
        .map(|c| c.with_sample_rate(cpal::SampleRate(SAMPLE_RATE)))
        .or(default.filter(|d| usable(d.sample_format())))
}

fn scan_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut inputs = Vec::new();
    if let Ok(devices) = host.input_devices() {
        for d in devices {
            if let Ok(n) = d.name() {
                inputs.push(n);
            }
        }
    }
    inputs.sort();
    inputs.dedup();
    inputs.truncate(16);
    inputs
}

/// The requested input device, or the OS default when it is not found.
fn pick_device(host: &cpal::Host, want: &Option<String>) -> Option<cpal::Device> {
    if let Some(name) = want {
        let found = host.input_devices().ok().and_then(|mut devices| {
            devices.find(|d| d.name().ok().as_deref() == Some(name.as_str()))
        });
        if found.is_some() {
            return found;
        }
    }
    host.default_input_device()
}

fn open_input(device: &cpal::Device, mic: Arc<MicQueue>) -> Result<(Stream, String), String> {
    let name = device.name().unwrap_or_else(|_| "microphone".into());
    let configs = device
        .supported_input_configs()
        .map(|c| c.collect())
        .unwrap_or_default();
    let supported =
        choose(configs, device.default_input_config().ok()).ok_or("no usable microphone format")?;
    let config: StreamConfig = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => input::<f32>(device, &config, mic, |v| v),
        SampleFormat::I16 => input::<i16>(device, &config, mic, |v| v as f32 / 32768.0),
        SampleFormat::I32 => {
            input::<i32>(device, &config, mic, |v| (v as f64 / 2147483648.0) as f32)
        }
        SampleFormat::U16 => input::<u16>(device, &config, mic, |v| v as f32 / 32768.0 - 1.0),
        _ => return Err("no usable microphone format".into()),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, name))
}

fn input<T: SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: &StreamConfig,
    mic: Arc<MicQueue>,
    convert: fn(T) -> f32,
) -> Result<Stream, String> {
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(config.sample_rate.0);
    let mut mono = Vec::new();
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                mono.clear();
                for frame in data.chunks(channels) {
                    let sum: f32 = frame.iter().map(|s| convert(*s)).sum();
                    resampler.push(sum / frame.len() as f32, &mut mono);
                }
                mic.push(&mono);
            },
            |e| eprintln!("voice_chat: microphone error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}
