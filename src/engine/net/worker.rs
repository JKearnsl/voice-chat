use super::{
    Activation, Activity, Controls, IDLE_LEVEL_DB, Mode, Redirect, SOURCE_IDLE, Shared,
    SpatialMode, Status,
};
use crate::audio::MicQueue;
use crate::audio::processing::{MicProcessor, voice_activated};
use crate::mix::{attenuation, spatial};
use crate::opus::{Decoder, Encoder, FRAME};
use crate::playback::{Placement, Playback, PlaybackFrame};
use crate::proto::{In, Link, Out, Secret, Sound, SoundKind};
use mod_api::{MAX_UDP_DATAGRAM, MAX_UDP_POLL, UdpDatagram, UdpSocketRef};
use std::collections::{BTreeMap, HashMap};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("unknown voice host {host}: {e}"))?
        .collect();
    addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or(addrs.first())
        .copied()
        .ok_or_else(|| format!("unknown voice host {host}"))
}

struct Transport {
    socket: UdpSocketRef,
    peer: SocketAddr,
    destination: String,
    error: Mutex<Option<String>>,
}

impl Transport {
    fn new(socket: UdpSocketRef, peer: SocketAddr) -> Self {
        Self {
            socket,
            peer,
            destination: peer.to_string(),
            error: Mutex::new(None),
        }
    }

    fn send(&self, link: &Link, packet: &Out) {
        if self.error.lock().unwrap().is_some() {
            return;
        }
        let bytes = link.write(packet);
        let result = if bytes.len() > MAX_UDP_DATAGRAM {
            Err(format!(
                "voice packet is too large for UDP: {} bytes",
                bytes.len()
            ))
        } else {
            match self.socket.send_to(&self.destination, &bytes) {
                Ok(sent) if sent as usize == bytes.len() => Ok(()),
                Ok(sent) => Err(format!("incomplete voice UDP send: {sent}/{}", bytes.len())),
                Err(e) => Err(format!("voice UDP send failed: {e:?}")),
            }
        };
        if let Err(error) = result {
            let mut slot = self.error.lock().unwrap();
            if slot.is_none() {
                *slot = Some(error);
            }
        }
    }

    fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }

    fn poll(&self) -> Vec<UdpDatagram> {
        let mut received = Vec::new();
        loop {
            let datagrams = self.socket.poll();
            let full = datagrams.len() == MAX_UDP_POLL;
            received.extend(datagrams.into_iter().filter(|datagram| {
                datagram
                    .source
                    .parse::<SocketAddr>()
                    .is_ok_and(|source| source == self.peer)
            }));
            if !full {
                return received;
            }
        }
    }
}

pub(super) struct Worker {
    pub secret: Secret,
    pub server: (String, u16),
    pub redirect: Redirect,
    pub socket: UdpSocketRef,
    pub shared: Arc<Shared>,
    pub playback: Arc<dyn Playback>,
    pub mic: Arc<MicQueue>,
    pub generation: u64,
}

pub(super) fn run(worker: Worker) -> Result<(), String> {
    let Worker {
        secret,
        server: (server_host, server_port),
        redirect,
        socket,
        shared,
        playback,
        mic,
        generation,
    } = worker;
    let shared = &shared;
    let playback = &playback;
    // The game connected to the SRV target, if any: so does the voice.
    let (game_host, _) = redirect(&server_host, server_port);
    let (host, port) = secret.voice_address(&game_host);
    let addr = resolve(&host, port)?;
    let transport = Arc::new(Transport::new(socket, addr));
    let keep_alive = Duration::from_millis(u64::from(secret.keep_alive) * 10);
    let own = secret.player;
    let link = Arc::new(Link::new(secret));
    let connected = Arc::new(AtomicBool::new(false));

    // The mic thread stops with this one, whatever ends it.
    let quit = Arc::new(AtomicBool::new(false));
    let mic_thread = {
        let (transport, link, shared, connected, quit) = (
            transport.clone(),
            link.clone(),
            shared.clone(),
            connected.clone(),
            quit.clone(),
        );
        std::thread::Builder::new()
            .name("voice_chat-mic".into())
            .spawn(move || mic_loop(&transport, &link, &shared, &mic, &quit, &connected))
            .map_err(|e| format!("starting microphone thread: {e}"))?
    };

    let send = |p: &Out| transport.send(&link, p);
    let mut authenticated = false;
    let mut last_try: Option<Instant> = None;
    let mut last_keep_alive = Instant::now();
    let mut channels: HashMap<u128, Channel> = HashMap::new();
    let result = loop {
        if shared.connection.load(Ordering::Relaxed) != generation {
            break Ok(());
        }
        if let Some(error) = transport.error() {
            break Err(error);
        }
        if transport.socket.is_closed() {
            break Err("the voice UDP socket was closed".into());
        }
        let now = Instant::now();
        if !connected.load(Ordering::Relaxed) {
            if last_try.is_none_or(|t| now - t >= Duration::from_secs(1)) {
                last_try = Some(now);
                send(if authenticated {
                    &Out::ConnectionCheck
                } else {
                    &Out::Authenticate
                });
            }
        } else if now - last_keep_alive > keep_alive {
            break Err("the voice server stopped answering".into());
        }
        shared.prune(now);
        channels.retain(|_, c| now - c.used < SOURCE_IDLE);
        let datagrams = transport.poll();
        let received = !datagrams.is_empty();
        for datagram in datagrams {
            let Ok(Some(packet)) = link.read(&datagram.bytes) else {
                continue;
            };
            match packet {
                In::AuthenticateAck { nonce } => {
                    if !authenticated {
                        authenticated = true;
                        *link.nonce.lock().unwrap() = nonce;
                        last_try = None;
                    }
                }
                In::ConnectionCheckAck => {
                    if authenticated && !connected.swap(true, Ordering::Relaxed) {
                        shared.set_status(Status::Connected);
                        last_keep_alive = now;
                    }
                }
                In::KeepAlive => {
                    last_keep_alive = now;
                    send(&Out::KeepAlive);
                }
                In::Ping { id, timestamp } => send(&Out::Ping { id, timestamp }),
                In::Sound(sound) => {
                    if !shared.controls.lock().unwrap().disabled {
                        play(sound, own, shared, playback.as_ref(), &mut channels);
                    }
                }
            }
        }
        if !received {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    connected.store(false, Ordering::Relaxed);
    quit.store(true, Ordering::Relaxed);
    let _ = mic_thread.join();
    result
}

struct Channel {
    decoder: Decoder,
    last: i64,
    used: Instant,
    pending: BTreeMap<i64, Sound>,
    pending_since: Option<Instant>,
}

impl Channel {
    fn accept(&mut self, sound: Sound, now: Instant) -> Vec<Sound> {
        if self.last < 0 || sound.sequence == self.last + 1 {
            return self.drain(sound);
        }
        if sound.sequence <= self.last {
            return Vec::new();
        }
        self.pending.insert(sound.sequence, sound);
        self.pending_since.get_or_insert(now);
        let expired = self
            .pending_since
            .is_some_and(|since| now.saturating_duration_since(since) >= Duration::from_millis(60));
        if self.pending.len() <= 8 && !expired {
            return Vec::new();
        }
        self.pending
            .pop_first()
            .map_or_else(Vec::new, |(_, sound)| self.drain(sound))
    }

    fn drain(&mut self, sound: Sound) -> Vec<Sound> {
        let mut ready = vec![sound];
        loop {
            let next = ready.last().unwrap().sequence + 1;
            let Some(sound) = self.pending.remove(&next) else {
                break;
            };
            ready.push(sound);
        }
        if self.pending.is_empty() {
            self.pending_since = None;
        }
        ready
    }
}

const MAX_CATEGORY_VOLUME: f32 = 4.0;

fn source_volume(
    controls: &Controls,
    parents: &HashMap<String, Option<String>>,
    sender: u128,
    category: Option<&str>,
) -> f32 {
    if let Some(volume) = controls.player_volumes.get(&sender) {
        return controls.volume * volume;
    }
    let id = category.unwrap_or("other");
    let volume = controls.category_volumes.get(id).copied().unwrap_or(1.0);
    let parent = parents.get(id).and_then(Option::as_ref).and_then(|parent| {
        parents
            .get(parent)
            .is_some_and(Option::is_none)
            .then_some(parent)
    });
    let effective = parent.map_or(volume, |parent| {
        (volume
            * controls
                .category_volumes
                .get(parent)
                .copied()
                .unwrap_or(1.0))
        .min(MAX_CATEGORY_VOLUME)
    });
    controls.volume * effective
}

fn spatial_gains(
    mode: SpatialMode,
    listener: &crate::mix::Listener,
    at: [f64; 3],
    distance: f32,
) -> Option<[f32; 2]> {
    match mode {
        SpatialMode::Normal => spatial(listener, at, distance),
        SpatialMode::Reduced => {
            let d = [
                at[0] - listener.eye[0],
                at[1] - listener.eye[1],
                at[2] - listener.eye[2],
            ];
            let actual = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
            attenuation(actual, distance).map(|level| [level, level])
        }
        SpatialMode::Disabled => Some([1.0, 1.0]),
    }
}

fn positioned_output(
    mode: SpatialMode,
    listener: &crate::mix::Listener,
    at: [f64; 3],
    distance: f32,
    volume: f32,
) -> Option<([f32; 2], Placement, f32)> {
    let gain = spatial_gains(mode, listener, at, distance)?;
    let (placement, stream_volume) = match mode {
        SpatialMode::Normal => (
            Placement::At {
                position: at,
                range: distance,
            },
            volume,
        ),
        SpatialMode::Reduced => (Placement::Flat, volume * gain[0]),
        SpatialMode::Disabled => (Placement::Flat, volume),
    };
    Some((gain.map(|g| g * volume), placement, stream_volume))
}

/// `AudioChannel.run` and `writeToSpeaker`: decode in order, conceal what
/// was lost, and place the voice where its sender is.
fn play(
    s: Sound,
    own: u128,
    shared: &Shared,
    playback: &dyn Playback,
    channels: &mut HashMap<u128, Channel>,
) {
    let reorder = shared.controls.lock().unwrap().packet_buffering;
    play_with_buffer(s, own, shared, playback, channels, reorder);
}

fn play_with_buffer(
    s: Sound,
    own: u128,
    shared: &Shared,
    playback: &dyn Playback,
    channels: &mut HashMap<u128, Channel>,
    reorder: bool,
) {
    let now = Instant::now();
    shared.sources.lock().unwrap().insert(s.sender, now);
    let ch = match channels.entry(s.channel) {
        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::hash_map::Entry::Vacant(e) => match Decoder::new() {
            Ok(decoder) => e.insert(Channel {
                decoder,
                last: -1,
                used: now,
                pending: BTreeMap::new(),
                pending_since: None,
            }),
            Err(_) => return,
        },
    };
    ch.used = now;
    if s.data.is_empty() {
        // The sender stopped talking.
        ch.last = -1;
        ch.pending.clear();
        ch.pending_since = None;
        ch.decoder.reset();
        playback.end(s.channel);
        shared.talking.lock().unwrap().remove(&s.sender);
        return;
    }
    if reorder && s.sequence >= 0 {
        let pending = ch.accept(s, now);
        for sound in pending {
            play_with_buffer(sound, own, shared, playback, channels, false);
        }
        return;
    }
    ch.pending.clear();
    ch.pending_since = None;
    let mut frames = Vec::new();
    if s.sequence < 0 {
        // A plugin's raw 16 bit little-endian PCM.
        let pcm: Vec<i16> = s
            .data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .collect();
        frames.extend(pcm.chunks(FRAME).map(|c| {
            let mut f = c.to_vec();
            f.resize(FRAME, 0);
            f
        }));
    } else {
        if ch.last >= 0 && s.sequence <= ch.last {
            return;
        }
        let mut lost = if ch.last >= 0 {
            s.sequence - ch.last - 1
        } else {
            0
        };
        if lost > 5 {
            ch.decoder.reset();
            lost = 0;
        }
        for i in 0..lost {
            frames.push(if i == lost - 1 {
                ch.decoder.decode(Some(&s.data), true)
            } else {
                ch.decoder.decode(None, false)
            });
        }
        frames.push(ch.decoder.decode(Some(&s.data), false));
        ch.last = s.sequence;
    }

    {
        let recording = shared.recording.lock().unwrap().clone();
        if let Some(recording) = recording {
            for frame in &frames {
                recording.source(s.channel, frame.clone());
            }
        }
    }
    let (volume, listener, mode, output_buffer) = {
        let c = shared.controls.lock().unwrap();
        let parents = shared.category_parents.lock().unwrap();
        let volume = source_volume(&c, &parents, s.sender, s.category.as_deref());
        let mode = c.spatial_mode;
        (
            volume,
            *shared.listener.lock().unwrap(),
            mode,
            c.output_buffer,
        )
    };
    let output = match s.kind {
        SoundKind::Entity { .. } if s.sender == own => {
            Some(([volume, volume], Placement::Flat, volume))
        }
        SoundKind::Group => Some(([volume, volume], Placement::Flat, volume)),
        SoundKind::Entity { distance, .. } => {
            let at = shared.players.lock().unwrap().get(&s.sender).copied();
            at.and_then(|at| positioned_output(mode, &listener, at, distance, volume))
        }
        SoundKind::Location { at, distance } => {
            positioned_output(mode, &listener, at, distance, volume)
        }
    };
    let Some((gain, placement, stream_volume)) = output else {
        return;
    };
    for pcm in frames {
        playback.push(
            s.channel,
            PlaybackFrame {
                pcm,
                gain,
                volume: stream_volume,
                placement,
                prebuffer_ms: output_buffer as u32 * 20,
            },
        );
    }
    if gain.iter().any(|g| *g > 0.0) {
        let whispering = matches!(
            s.kind,
            SoundKind::Entity {
                whispering: true,
                ..
            }
        );
        shared
            .talking
            .lock()
            .unwrap()
            .insert(s.sender, (now, whispering));
        let mut activity = shared.activity.lock().unwrap();
        let entry = activity.entry(s.sender).or_insert(Activity {
            last: now,
            count: 0,
        });
        entry.last = now;
        entry.count = entry.count.saturating_add(1);
    }
}

/// `MicThread`: each 20 ms frame of the microphone, sent while push to talk
/// is held or voice activation accepts it, and a little after.
fn mic_loop(
    transport: &Transport,
    link: &Link,
    shared: &Shared,
    mic: &MicQueue,
    stop: &AtomicBool,
    connected: &AtomicBool,
) {
    let mut encoder = match Encoder::new(link.secret.opus_application(), link.secret.mtu) {
        Ok(e) => e,
        Err(e) => {
            *shared.mic_error.lock().unwrap() = Some(e);
            return;
        }
    };
    let mut processor = MicProcessor::new();
    let mut sequence: i64 = 0;
    let mut sending = false;
    let mut hold = 0u32;
    let send = |p: &Out| transport.send(link, p);
    while !stop.load(Ordering::Relaxed) {
        let frame: Vec<f32> = {
            let mut q = mic.samples.lock().unwrap();
            while q.len() < FRAME && !stop.load(Ordering::Relaxed) {
                q = mic
                    .ready
                    .wait_timeout(q, Duration::from_millis(100))
                    .unwrap()
                    .0;
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if q.len() < FRAME {
                drop(q);
                shared.transmitting.store(false, Ordering::Relaxed);
                shared
                    .mic_level
                    .store(IDLE_LEVEL_DB.to_bits(), Ordering::Relaxed);
                shared.mic_speech.store(0, Ordering::Relaxed);
                let recording = shared.recording.lock().unwrap().clone();
                if let Some(recording) = recording {
                    recording.microphone(&[0; FRAME]);
                }
                continue;
            }
            q.drain(..FRAME).collect()
        };
        let c = shared.controls.lock().unwrap().mic();
        let processed = processor.process(
            &frame,
            c.mic_gain,
            c.auto_gain,
            c.noise_suppression,
            c.activation == Activation::Speech,
        );
        let pcm = processed.pcm;
        let db = processed.level_db;
        shared.mic_level.store(db.to_bits(), Ordering::Relaxed);
        shared.mic_speech.store(
            processed.speech.unwrap_or_default().to_bits(),
            Ordering::Relaxed,
        );
        let recording = shared.recording.lock().unwrap().clone();
        if let Some(recording) = recording {
            recording.microphone(&pcm);
        }

        let can = connected.load(Ordering::Relaxed) && !c.muted && !c.disabled;
        let mut talk = can
            && match c.mode {
                Mode::PushToTalk => c.ptt || c.whisper,
                Mode::Voice => voice_activated(c.activation, c.threshold_db, db, processed.speech),
            };
        if talk {
            hold = if c.mode == Mode::PushToTalk { 5 } else { 25 };
        } else if can && hold > 0 {
            hold -= 1;
            talk = true;
        }
        if talk {
            if let Ok(data) = encoder.encode(&pcm) {
                send(&Out::Mic {
                    data,
                    sequence,
                    whispering: c.whisper,
                });
                sequence += 1;
                sending = true;
            }
        } else if sending {
            send(&Out::Mic {
                data: Vec::new(),
                sequence,
                whispering: false,
            });
            sequence += 1;
            encoder.reset();
            sending = false;
            hold = 0;
        }
        shared.transmitting.store(sending, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{UdpDatagramSocket, UdpSendError};
    use std::collections::VecDeque;
    use std::net::UdpSocket;

    struct TestSocket(UdpSocket);

    impl UdpDatagramSocket for TestSocket {
        fn local_addr(&self) -> String {
            self.0.local_addr().unwrap().to_string()
        }

        fn send_to(&self, destination: &str, bytes: &[u8]) -> Result<u32, UdpSendError> {
            self.0
                .send_to(bytes, destination)
                .map(|sent| sent as u32)
                .map_err(|_| UdpSendError::Failed)
        }

        fn poll(&self) -> Vec<UdpDatagram> {
            let mut out = Vec::new();
            let mut buf = [0u8; MAX_UDP_DATAGRAM];
            while out.len() < MAX_UDP_POLL {
                match self.0.recv_from(&mut buf) {
                    Ok((n, source)) => {
                        out.push(UdpDatagram::new(source.to_string(), buf[..n].to_vec()))
                    }
                    Err(_) => break,
                }
            }
            out
        }

        fn is_closed(&self) -> bool {
            false
        }

        fn close(&self) {}
    }

    fn test_socket(socket: UdpSocket) -> UdpSocketRef {
        socket.set_nonblocking(true).unwrap();
        Arc::new(TestSocket(socket))
    }

    fn test_link(port: u16) -> Link {
        Link::new(Secret {
            compat: crate::proto::COMPAT_26,
            key: [7; 16],
            connection_id: None,
            port,
            player: 1,
            codec: 0,
            mtu: 1275,
            distance: 48.0,
            keep_alive: 1000,
            groups: true,
            voice_host: String::new(),
            allow_recording: false,
        })
    }

    #[derive(Default)]
    struct QueuedSocket {
        incoming: Mutex<VecDeque<UdpDatagram>>,
        send_error: Option<UdpSendError>,
        closed: AtomicBool,
    }

    impl UdpDatagramSocket for QueuedSocket {
        fn local_addr(&self) -> String {
            String::new()
        }

        fn send_to(&self, _destination: &str, bytes: &[u8]) -> Result<u32, UdpSendError> {
            match self.send_error {
                Some(error) => Err(error),
                None => Ok(bytes.len() as u32),
            }
        }

        fn poll(&self) -> Vec<UdpDatagram> {
            let mut incoming = self.incoming.lock().unwrap();
            (0..MAX_UDP_POLL)
                .filter_map(|_| incoming.pop_front())
                .collect()
        }

        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::Relaxed)
        }

        fn close(&self) {
            self.closed.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn threshold_and_speech_activation_have_distinct_decisions() {
        assert!(voice_activated(Activation::Threshold, -50.0, -40.0, None));
        assert!(!voice_activated(Activation::Threshold, -50.0, -60.0, None));
        assert!(voice_activated(Activation::Speech, -10.0, -60.0, Some(0.8)));
        assert!(!voice_activated(
            Activation::Speech,
            -80.0,
            -20.0,
            Some(0.2)
        ));
    }

    #[test]
    fn speech_activation_falls_back_to_db_without_rnnoise() {
        assert!(voice_activated(Activation::Speech, -50.0, -40.0, None));
        assert!(!voice_activated(Activation::Speech, -50.0, -60.0, None));
    }

    fn sound(sequence: i64) -> Sound {
        Sound {
            channel: 1,
            sender: 1,
            data: vec![1],
            sequence,
            kind: SoundKind::Group,
            category: None,
        }
    }

    fn test_channel() -> Channel {
        Channel {
            decoder: Decoder::new().unwrap(),
            last: 0,
            used: Instant::now(),
            pending: BTreeMap::new(),
            pending_since: None,
        }
    }

    #[test]
    fn packet_buffer_reorders_without_unbounded_waiting() {
        let mut channel = test_channel();
        let now = Instant::now();
        assert!(channel.accept(sound(2), now).is_empty());
        assert!(channel.accept(sound(4), now).is_empty());
        let ready = channel.accept(sound(1), now);
        assert_eq!(ready.iter().map(|s| s.sequence).collect::<Vec<_>>(), [1, 2]);
        channel.last = 2;
        let ready = channel.accept(sound(3), now);
        assert_eq!(ready.iter().map(|s| s.sequence).collect::<Vec<_>>(), [3, 4]);

        let mut channel = test_channel();
        assert!(channel.accept(sound(2), now).is_empty());
        channel.pending_since = Some(now - Duration::from_millis(61));
        let ready = channel.accept(sound(4), now);
        assert_eq!(ready.iter().map(|s| s.sequence).collect::<Vec<_>>(), [2]);
        for sequence in 10..30 {
            channel.accept(sound(sequence), now);
            assert!(channel.pending.len() <= 8);
        }
    }

    #[test]
    fn encrypted_packets_fit_the_sdk_datagram_limit() {
        let link = test_link(24454);
        let packets = [
            Out::Mic {
                data: vec![0; crate::proto::MAX_OPUS],
                sequence: i64::MAX,
                whispering: true,
            },
            Out::Authenticate,
            Out::ConnectionCheck,
            Out::KeepAlive,
            Out::Ping {
                id: u128::MAX,
                timestamp: i64::MAX,
            },
        ];
        for packet in packets {
            let datagram = link.write(&packet);
            assert!(
                datagram.len() <= MAX_UDP_DATAGRAM,
                "{packet:?} produced {} bytes",
                datagram.len()
            );
        }
    }

    #[test]
    fn transport_drains_full_polls_and_rejects_other_sources() {
        let peer: SocketAddr = "127.0.0.1:24454".parse().unwrap();
        let socket = Arc::new(QueuedSocket::default());
        socket
            .incoming
            .lock()
            .unwrap()
            .push_back(UdpDatagram::new("127.0.0.2:24454".into(), vec![99]));
        for value in 0..=MAX_UDP_POLL {
            socket
                .incoming
                .lock()
                .unwrap()
                .push_back(UdpDatagram::new(peer.to_string(), vec![value as u8]));
        }
        let transport = Transport::new(socket.clone(), peer);

        let received = transport.poll();

        assert_eq!(received.len(), MAX_UDP_POLL + 1);
        assert!(received.iter().all(|datagram| datagram.bytes != [99]));
        assert!(socket.incoming.lock().unwrap().is_empty());
        assert!(transport.poll().is_empty());
    }

    #[test]
    fn transport_surfaces_send_failures() {
        let peer: SocketAddr = "127.0.0.1:24454".parse().unwrap();
        let socket = Arc::new(QueuedSocket {
            send_error: Some(UdpSendError::Failed),
            ..QueuedSocket::default()
        });
        let transport = Transport::new(socket, peer);

        transport.send(&test_link(peer.port()), &Out::KeepAlive);

        assert_eq!(
            transport.error().as_deref(),
            Some("voice UDP send failed: Failed")
        );
    }

    #[test]
    fn resolves_numeric_ipv4_and_ipv6_voice_hosts() {
        assert_eq!(
            resolve("127.0.0.1", 24454).unwrap(),
            "127.0.0.1:24454".parse().unwrap()
        );
        assert_eq!(
            resolve("::1", 24454).unwrap(),
            "[::1]:24454".parse().unwrap()
        );
    }

    fn assert_loopback_transport(bind: &str) {
        let receiver = UdpSocket::bind(bind).unwrap();
        let sender = UdpSocket::bind(bind).unwrap();
        let receiver_addr = receiver.local_addr().unwrap();
        let sender_addr = sender.local_addr().unwrap();
        let sender_transport = Transport::new(test_socket(sender), receiver_addr);
        let receiver_transport = Transport::new(test_socket(receiver), sender_addr);
        let link = test_link(receiver_addr.port());

        let server_datagram = crate::buf::Writer::new()
            .u8(crate::proto::MAGIC)
            .byte_array(&link.crypt.encrypt(&[0x8]))
            .finish();
        match link.read(&server_datagram) {
            Ok(Some(In::KeepAlive)) => {}
            Ok(Some(_)) => panic!("wrote the wrong voice packet"),
            Ok(None) => panic!("the written voice packet was ignored"),
            Err(error) => panic!("could not read the written voice packet: {error}"),
        }
        sender_transport
            .socket
            .send_to(&sender_transport.destination, &server_datagram)
            .unwrap();
        assert_eq!(sender_transport.error(), None);
        let mut received = Vec::new();
        for _ in 0..200 {
            received = receiver_transport.poll();
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(received.len(), 1);
        assert_eq!(received[0].bytes, server_datagram);
        match link.read(&received[0].bytes) {
            Ok(Some(In::KeepAlive)) => {}
            Ok(Some(_)) => panic!("received the wrong voice packet"),
            Ok(None) => panic!("the voice packet was ignored"),
            Err(error) => panic!("could not read the voice packet: {error}"),
        }
    }

    #[test]
    fn transport_exchanges_ipv4_loopback_datagrams() {
        assert_loopback_transport("127.0.0.1:0");
    }

    #[test]
    fn transport_exchanges_ipv6_loopback_datagrams_when_available() {
        if UdpSocket::bind("[::1]:0").is_err() {
            return;
        }
        assert_loopback_transport("[::1]:0");
    }

    #[test]
    fn microphone_waits_for_a_full_frame_without_stopping() {
        use crate::buf::PacketReader;

        fn receive(socket: &UdpSocket, link: &Link, timeout: Duration) -> Option<(Vec<u8>, i64)> {
            socket.set_read_timeout(Some(timeout)).unwrap();
            let mut datagram = [0u8; 2048];
            let n = socket.recv(&mut datagram).ok()?;
            let mut reader = PacketReader::new(&datagram[..n]);
            assert_eq!(reader.u8().unwrap(), crate::proto::MAGIC);
            reader.uuid().unwrap();
            let sealed = reader.byte_array(crate::proto::MAX_PACKET).unwrap();
            let plain = link.crypt.decrypt(sealed).unwrap();
            let mut reader = PacketReader::new(&plain);
            assert_eq!(reader.u8().unwrap(), 1);
            let data = reader.byte_array(crate::proto::MAX_OPUS).unwrap().to_vec();
            Some((data, reader.i64().unwrap()))
        }

        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let transport = Transport::new(test_socket(sender), receiver.local_addr().unwrap());
        let link = test_link(receiver.local_addr().unwrap().port());
        let shared = Shared::default();
        shared.controls.lock().unwrap().ptt = true;
        let mic = MicQueue::default();
        let stop = AtomicBool::new(false);
        let connected = AtomicBool::new(true);
        let (prime, partial, full) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                mic_loop(&transport, &link, &shared, &mic, &stop, &connected);
            });
            mic.push(&[0.25; FRAME]);
            let prime = receive(&receiver, &link, Duration::from_secs(2));
            mic.push(&[0.25; FRAME / 2]);
            let partial = receive(&receiver, &link, Duration::from_millis(150));
            mic.push(&[0.25; FRAME / 2]);
            let full = receive(&receiver, &link, Duration::from_secs(2));
            stop.store(true, Ordering::Relaxed);
            mic.push(&[0.0; FRAME]);
            worker.join().unwrap();
            (prime, partial, full)
        });

        let (prime, prime_sequence) = prime.expect("initial audio packet");
        assert!(!prime.is_empty());
        assert_eq!(prime_sequence, 0);
        assert!(
            partial.is_none(),
            "a partial frame must not emit a stop packet: {partial:?}"
        );
        let (full, full_sequence) = full.expect("audio after both partial chunks");
        assert!(!full.is_empty());
        assert_eq!(full_sequence, 1);
    }

    #[test]
    fn spatial_modes_keep_distance_and_panning_separate() {
        let listener = crate::mix::Listener::default();
        let at = [-10.0, 0.0, 0.0];
        let normal = spatial_gains(SpatialMode::Normal, &listener, at, 48.0).unwrap();
        let reduced = spatial_gains(SpatialMode::Reduced, &listener, at, 48.0).unwrap();
        assert!(normal[0] < normal[1]);
        assert_eq!(reduced[0], reduced[1]);
        assert!(reduced[0] < 1.0);
        assert_eq!(
            spatial_gains(SpatialMode::Disabled, &listener, at, 48.0),
            Some([1.0, 1.0])
        );
    }

    #[test]
    fn category_volume_matches_svc_parent_rules() {
        let mut controls = Controls::default();
        controls.category_volumes.insert("music".into(), 0.5);
        controls.category_volumes.insert("ambient".into(), 0.5);
        controls.category_volumes.insert("other".into(), 0.25);
        controls.category_volumes.insert("loud".into(), 1.5);
        controls.category_volumes.insert("child".into(), 2.0);
        controls.category_volumes.insert("capped".into(), 2.0);
        controls.category_volumes.insert("max".into(), 2.0);
        let mut parents = HashMap::new();
        parents.insert("music".into(), Some("ambient".into()));
        parents.insert("ambient".into(), None);
        parents.insert("loud".into(), Some("ambient".into()));
        parents.insert("child".into(), Some("music".into()));
        parents.insert("capped".into(), Some("max".into()));
        parents.insert("max".into(), None);
        assert_eq!(source_volume(&controls, &parents, 1, Some("music")), 0.25);
        assert_eq!(source_volume(&controls, &parents, 1, Some("loud")), 0.75);
        assert_eq!(source_volume(&controls, &parents, 1, Some("child")), 2.0);
        assert_eq!(source_volume(&controls, &parents, 1, Some("capped")), 4.0);
        assert_eq!(source_volume(&controls, &parents, 1, None), 0.25);
        controls.player_volumes.insert(1, 0.8);
        assert_eq!(source_volume(&controls, &parents, 1, Some("music")), 0.8);
    }
}
