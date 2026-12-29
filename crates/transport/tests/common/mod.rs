//! A technician made with a second `str0m`, and a pretend encoder.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use nx_media::EncodedFrame;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::media::{Direction, KeyframeRequestKind, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceCreds, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub enum Seen {
    Connected,
    Open,
    Data(String, Vec<u8>),
    Frame(ReceivedFrame),
    /// The other side said that it is leaving.
    Closed,
}

pub struct ReceivedFrame {
    pub annex_b: Vec<u8>,
    pub index: u32,
    #[allow(dead_code, reason = "only the tests of the agent look at it")]
    pub keyframe: bool,
    pub received_at: Instant,
    /// It is a keyframe or follows the last one that could be decoded.
    pub decodable: bool,
}

type Public<'a> = Box<dyn FnOnce(SocketAddr) -> SocketAddr + Send + 'a>;

pub struct Technician {
    rtc: Rtc,
    offer: String,
    pending: SdpPendingOffer,
    socket: UdpSocket,
    same_address: std::net::UdpSocket,
}

/// A technician at work in its own task, which ends when this is dropped.
///
/// An order for `KEYFRAME` asks for one, and the rest go to that channel.
pub struct Connected {
    pub seen: mpsc::UnboundedReceiver<Seen>,
    orders: mpsc::UnboundedSender<(String, Vec<u8>)>,
    /// Sends from the same address, as anybody can pretend to do.
    pub same_address: std::net::UdpSocket,
}

pub const KEYFRAME: &str = "a keyframe";

/// Each packet of the handshake that gets lost is sent again, and waits longer
/// every time: 1 s, 2 s, 4 s...
pub const CONNECTING: Duration = Duration::from_secs(20);

fn base_config() -> RtcConfig {
    Rtc::builder()
        .clear_codecs()
        .enable_h264(true)
        // As many packets as the largest frame of the tests.
        .set_reordering_size_video(500)
}

impl Technician {
    pub async fn new() -> (Self, String) {
        Self::with(base_config(), &[], None).await
    }

    /// One that others see with another address, which `public` gives from its
    /// own: it is behind a router.
    #[allow(dead_code, reason = "only the tests with routers use it")]
    pub async fn behind(public: impl FnOnce(SocketAddr) -> SocketAddr + Send) -> (Self, String) {
        Self::with(base_config(), &[], Some(Box::new(public))).await
    }

    /// Opens other channels besides the three expected ones.
    pub async fn with_channels(labels: &[&str]) -> (Self, String) {
        Self::with(base_config(), labels, None).await
    }

    /// Somebody who has read that offer, and can take the place of whoever made
    /// it in everything but its key.
    pub async fn impostor(offer: &str) -> Self {
        let value = |name| {
            let line = offer.lines().find_map(|line| line.strip_prefix(name));
            line.expect(name).to_owned()
        };
        let credentials = IceCreds {
            ufrag: value("a=ice-ufrag:"),
            pass: value("a=ice-pwd:"),
        };
        let config = base_config().set_local_ice_credentials(credentials);
        Self::with(config, &[], None).await.0
    }

    async fn with(config: RtcConfig, extra: &[&str], public: Option<Public<'_>>) -> (Self, String) {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let same_address = socket.try_clone().unwrap();
        let socket = UdpSocket::from_std(socket).unwrap();
        let mut rtc = config.build(Instant::now());
        let address = socket.local_addr().unwrap();
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
        if let Some(public) = public {
            let seen = Candidate::server_reflexive(public(address), address, "udp");
            rtc.add_local_candidate(seen.unwrap());
        }

        let mut changes = rtc.sdp_api();
        changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        changes.add_channel_with_config(ChannelConfig {
            label: "pointer".into(),
            ordered: false,
            reliability: Reliability::MaxRetransmits { retransmits: 0 },
            ..ChannelConfig::default()
        });
        for label in ["input", "control"].iter().chain(extra) {
            changes.add_channel(label.to_string());
        }
        let (offer, pending) = changes.apply().unwrap();
        let offer = offer.to_sdp_string();
        let technician = Self {
            rtc,
            offer: offer.clone(),
            pending,
            socket,
            same_address,
        };
        (technician, offer)
    }

    pub fn start(mut self, answer: &str) -> Connected {
        let answer = with_names_of(&self.offer, answer);
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        self.rtc
            .sdp_api()
            .accept_answer(self.pending, answer)
            .unwrap();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let (orders, orders_rx) = mpsc::unbounded_channel();
        tokio::spawn(run(self.rtc, self.socket, seen_tx, orders_rx));
        Connected {
            seen,
            orders,
            same_address: self.same_address,
        }
    }
}

/// The answer to another offer, as if it were to this one. Both have the same
/// sections, and only their names differ. It changes nothing in one to this.
fn with_names_of(offer: &str, answer: &str) -> String {
    let is_name = |line: &&str| line.starts_with("a=mid:") || line.starts_with("a=group:");
    let mut names = offer.lines().filter(is_name);
    let lines = answer.lines().map(|line| match is_name(&line) {
        true => names.next().expect("as many sections"),
        false => line,
    });
    lines.flat_map(|line| [line, "\r\n"]).collect()
}

impl Connected {
    pub fn send(&self, label: &str, data: &[u8]) {
        self.orders.send((label.into(), data.into())).unwrap();
    }

    pub async fn wait_open(&mut self, count: usize) {
        for _ in 0..count {
            while !matches!(self.next().await, Seen::Open) {}
        }
    }

    pub async fn next(&mut self) -> Seen {
        self.next_within(Duration::from_secs(5)).await
    }

    pub async fn next_within(&mut self, time: Duration) -> Seen {
        tokio::time::timeout(time, self.seen.recv())
            .await
            .expect("nothing reached the technician in time")
            .expect("the technician stopped")
    }

    pub async fn next_frame(&mut self) -> ReceivedFrame {
        loop {
            if let Seen::Frame(frame) = self.next().await {
                return frame;
            }
        }
    }
}

async fn run(
    mut rtc: Rtc,
    socket: UdpSocket,
    seen: mpsc::UnboundedSender<Seen>,
    mut orders: mpsc::UnboundedReceiver<(String, Vec<u8>)>,
) {
    let mut channels: Vec<(ChannelId, String)> = Vec::new();
    let mut video = None;
    let mut decoder = Decoder::default();
    let mut buffer = [0; 2048];
    let address = socket.local_addr().unwrap();
    loop {
        let deadline = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(at)) => break at,
                Ok(Output::Transmit(packet)) => {
                    let _ = socket.send_to(&packet.contents, packet.destination).await;
                }
                Ok(Output::Event(event)) => {
                    let news = match event {
                        Event::Connected => Seen::Connected,
                        Event::Closed => Seen::Closed,
                        Event::ChannelOpen(id, label) => {
                            channels.push((id, label));
                            Seen::Open
                        }
                        Event::ChannelData(message) => {
                            let (_, label) =
                                channels.iter().find(|(id, _)| *id == message.id).unwrap();
                            Seen::Data(label.clone(), message.data)
                        }
                        Event::MediaData(media) => {
                            video = Some(media.mid);
                            let frame = decoder.receive(media.data.to_vec(), media.contiguous);
                            // What a browser does when it cannot go on.
                            if !frame.decodable && decoder.may_complain() {
                                let mut writer = rtc.writer(media.mid).unwrap();
                                let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                            }
                            Seen::Frame(frame)
                        }
                        _ => continue,
                    };
                    let _ = seen.send(news);
                }
                Err(_) => return,
            }
        };
        tokio::select! {
            received = socket.recv_from(&mut buffer) => {
                let Ok((length, source)) = received else { continue };
                let contents = &buffer[..length];
                let packet = Receive::new(Protocol::Udp, source, address, contents);
                if let Ok(packet) = packet {
                    let _ = rtc.handle_input(Input::Receive(Instant::now(), packet));
                }
            }
            order = orders.recv() => {
                let Some((label, data)) = order else { return };
                if label == KEYFRAME {
                    let mut writer = rtc.writer(video.expect("an image")).unwrap();
                    let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                    continue;
                }
                let (id, _) = channels.iter().find(|(_, l)| *l == label).expect("open channel");
                let mut channel = rtc.channel(*id);
                let sent = channel.as_mut().map(|channel| channel.write(true, &data));
                // Some of these are lost if there are too many, or at the end.
                assert!(matches!(sent, Some(Ok(true))) || label == "pointer");
            }
            () = tokio::time::sleep_until(deadline.into()) => {
                if rtc.handle_input(Input::Timeout(Instant::now())).is_err() {
                    return;
                }
            }
        }
    }
}

#[derive(Default)]
struct Decoder {
    last_decoded: Option<u32>,
    last_complaint: Option<Instant>,
}

impl Decoder {
    /// `contiguous` if nothing was lost since the frame before.
    fn receive(&mut self, annex_b: Vec<u8>, contiguous: bool) -> ReceivedFrame {
        let (number, keyframe) = read_frame(&annex_b);
        // Those of a real encoder have no number.
        let next = self.last_decoded.map_or(0, |last| last + 1);
        let index = number.unwrap_or(next + u32::from(!contiguous));
        let follows = self.last_decoded.is_some_and(|last| index == last + 1);
        let decodable = keyframe || follows;
        if decodable {
            self.last_decoded = Some(index);
        }
        ReceivedFrame {
            annex_b,
            index,
            keyframe,
            received_at: Instant::now(),
            decodable,
        }
    }

    fn may_complain(&mut self) -> bool {
        let now = Instant::now();
        let recent = |at| now - at < Duration::from_millis(200);
        if self.last_complaint.is_some_and(recent) {
            return false;
        }
        self.last_complaint = Some(now);
        true
    }
}

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Something shaped like H.264: only the headers are real. It says its number
/// in digits that never look like a start code.
pub fn frame(index: u32, keyframe: bool, bytes: usize) -> EncodedFrame {
    let mut annex_b = Vec::with_capacity(bytes + 64);
    if keyframe {
        annex_b.extend(START_CODE);
        annex_b.extend([0x67, 0x42, 0xe0, 0x1f, 0xda, 0x01, 0x40]);
        annex_b.extend(START_CODE);
        annex_b.extend([0x68, 0xce, 0x3c, 0x80]);
    }
    annex_b.extend(START_CODE);
    annex_b.push(if keyframe { 0x65 } else { 0x41 });
    annex_b.extend(format!("{index:010}").bytes());
    annex_b.resize(annex_b.len().max(bytes), 0xaa);
    EncodedFrame {
        annex_b,
        keyframe,
        captured_at: Instant::now(),
    }
}

/// The number that `frame` wrote, if it did, and whether it is a keyframe.
fn read_frame(annex_b: &[u8]) -> (Option<u32>, bool) {
    let at = annex_b
        .windows(3)
        // Those of a real encoder may lack the first zero.
        .rposition(|w| w == &START_CODE[1..])
        .expect("a start code");
    let picture = &annex_b[at + 3..];
    let digits = picture.get(1..11).and_then(|d| std::str::from_utf8(d).ok());
    let number = digits.and_then(|digits| digits.parse().ok());
    (number, picture[0] & 0x1f == 5)
}
