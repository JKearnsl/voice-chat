use crate::opus::{FRAME, SAMPLE_RATE};
use std::collections::HashMap;
use std::fs::{File, create_dir_all};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

const QUEUE: usize = 256;

static UNIQUE: AtomicU64 = AtomicU64::new(0);

enum Event {
    Microphone(Box<[i16; FRAME]>),
    Source {
        channel: u128,
        pcm: Vec<i16>,
        gain: [f32; 2],
    },
}

pub(crate) struct Recording {
    sender: Mutex<Option<mpsc::SyncSender<Event>>>,
    worker: Option<std::thread::JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
    started: Instant,
    path: PathBuf,
}

impl Recording {
    pub(crate) fn start() -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let unique = UNIQUE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join("voice_chat")
            .join("recordings")
            .join(format!("{stamp}-{unique}"));
        Self::start_at(path)
    }

    fn start_at(path: PathBuf) -> Result<Self, String> {
        create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        let error = Arc::new(Mutex::new(None));
        let worker_error = error.clone();
        let worker_path = path.clone();
        let worker = std::thread::Builder::new()
            .name("voice_chat-recording".into())
            .spawn(move || record(&worker_path, receiver, &worker_error))
            .map_err(|e| format!("starting recording: {e}"))?;
        Ok(Self {
            sender: Mutex::new(Some(sender)),
            worker: Some(worker),
            error,
            started: Instant::now(),
            path,
        })
    }

    pub(crate) fn microphone(&self, pcm: &[i16; FRAME]) {
        self.send(Event::Microphone(Box::new(*pcm)));
    }

    pub(crate) fn source(&self, channel: u128, pcm: Vec<i16>, gain: [f32; 2]) {
        self.send(Event::Source { channel, pcm, gain });
    }

    fn send(&self, event: Event) {
        let result = self.sender.lock().unwrap().as_ref().map(|sender| {
            sender.try_send(event).map_err(|e| match e {
                mpsc::TrySendError::Full(_) => "recording queue is full".to_owned(),
                mpsc::TrySendError::Disconnected(_) => "recording writer stopped".to_owned(),
            })
        });
        if let Some(Err(error)) = result {
            *self.error.lock().unwrap() = Some(error);
        }
    }

    pub(crate) fn duration(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.sender.lock().unwrap().take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn record(path: &Path, receiver: mpsc::Receiver<Event>, error: &Mutex<Option<String>>) {
    let mut microphone = None;
    let mut sources: HashMap<u128, WavWriter> = HashMap::new();
    while let Ok(event) = receiver.recv() {
        let result = match event {
            Event::Microphone(pcm) => {
                let writer = match microphone {
                    Some(ref mut writer) => Ok(writer),
                    None => match WavWriter::create(&path.join("microphone.wav")) {
                        Ok(writer) => Ok(microphone.insert(writer)),
                        Err(error) => Err(error),
                    },
                };
                writer.and_then(|writer| writer.append(pcm.as_slice()))
            }
            Event::Source { channel, pcm, gain } => {
                let writer = match sources.entry(channel) {
                    std::collections::hash_map::Entry::Occupied(entry) => Ok(entry.into_mut()),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let file = path.join(format!("source-{channel:032x}.wav"));
                        match WavWriter::create(&file) {
                            Ok(writer) => Ok(entry.insert(writer)),
                            Err(error) => Err(error),
                        }
                    }
                };
                writer.and_then(|writer| writer.append_stereo(&pcm, gain))
            }
        };
        if let Err(io_error) = result {
            *error.lock().unwrap() = Some(io_error.to_string());
            break;
        }
    }
    if let Some(writer) = &mut microphone {
        writer.finalize();
    }
    for writer in sources.values_mut() {
        writer.finalize();
    }
}

struct WavWriter {
    file: BufWriter<File>,
    frames: u64,
    finished: bool,
}

impl WavWriter {
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut writer = Self {
            file: BufWriter::new(File::create(path)?),
            frames: 0,
            finished: false,
        };
        writer.header()?;
        Ok(writer)
    }

    fn append(&mut self, pcm: &[i16]) -> std::io::Result<()> {
        for sample in pcm {
            self.file.write_all(&sample.to_le_bytes())?;
            self.file.write_all(&sample.to_le_bytes())?;
        }
        self.frames += pcm.len() as u64;
        Ok(())
    }

    fn append_stereo(&mut self, pcm: &[i16], gain: [f32; 2]) -> std::io::Result<()> {
        for sample in pcm {
            for gain in gain {
                let sample = (f32::from(*sample) * gain).clamp(-32768.0, 32767.0) as i16;
                self.file.write_all(&sample.to_le_bytes())?;
            }
        }
        self.frames += pcm.len() as u64;
        Ok(())
    }

    fn header(&mut self) -> std::io::Result<()> {
        let data = (self.frames * 4).min(u64::from(u32::MAX)) as u32;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(b"RIFF")?;
        self.file
            .write_all(&36u32.saturating_add(data).to_le_bytes())?;
        self.file.write_all(b"WAVEfmt ")?;
        self.file.write_all(&16u32.to_le_bytes())?;
        self.file.write_all(&1u16.to_le_bytes())?;
        self.file.write_all(&2u16.to_le_bytes())?;
        self.file.write_all(&SAMPLE_RATE.to_le_bytes())?;
        self.file.write_all(&(SAMPLE_RATE * 4).to_le_bytes())?;
        self.file.write_all(&4u16.to_le_bytes())?;
        self.file.write_all(&16u16.to_le_bytes())?;
        self.file.write_all(b"data")?;
        self.file.write_all(&data.to_le_bytes())?;
        Ok(())
    }

    fn finalize(&mut self) {
        if !self.finished {
            if let Err(error) = self.header().and_then(|_| self.file.flush()) {
                eprintln!("voice_chat: finalizing recording: {error}");
            }
            self.finished = true;
        }
    }
}

impl Drop for WavWriter {
    fn drop(&mut self) {
        self.finalize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_standard_finalized_wav_tracks() {
        let path = PathBuf::from("target").join(format!(
            "recording-test-{}-{}",
            std::process::id(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        ));
        {
            let recording = Recording::start_at(path.clone()).unwrap();
            recording.microphone(&[1000; FRAME]);
            recording.source(7, vec![1000, -1000], [1.0, 0.5]);
        }
        let microphone = std::fs::read(path.join("microphone.wav")).unwrap();
        let source =
            std::fs::read(path.join("source-00000000000000000000000000000007.wav")).unwrap();
        assert_eq!(&microphone[..4], b"RIFF");
        assert_eq!(&microphone[8..12], b"WAVE");
        assert_eq!(
            u32::from_le_bytes(microphone[24..28].try_into().unwrap()),
            SAMPLE_RATE
        );
        assert_eq!(
            u16::from_le_bytes(microphone[22..24].try_into().unwrap()),
            2
        );
        assert_eq!(
            u32::from_le_bytes(microphone[40..44].try_into().unwrap()),
            (FRAME * 4) as u32
        );
        assert_eq!(microphone.len(), 44 + FRAME * 4);
        assert_eq!(u32::from_le_bytes(source[40..44].try_into().unwrap()), 8);
        assert_eq!(&source[44..52], &[232, 3, 244, 1, 24, 252, 12, 254]);
        std::fs::remove_dir_all(path).unwrap();
    }
}
