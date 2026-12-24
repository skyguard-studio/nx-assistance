use std::collections::VecDeque;
use std::thread;
use std::time::{Duration, Instant};

use nx_protocol::{ControlMessage, MAX_CURSOR_SIDE};
use windows::Win32::Foundation::{E_ACCESSDENIED, POINT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_TEXTURE2D_DESC, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::core::Interface;

use crate::{Frame, Gpu, MediaError};

/// Wait between attempts to capture again after losing access.
const RETRY: Duration = Duration::from_millis(200);
/// Longest single wait of `next`.
const MAX_WAIT: Duration = Duration::from_secs(3600);
/// Wait between checks for a new image.
const POLL: Duration = Duration::from_millis(1);
/// How long failures other than a protected screen may last. Changing the
/// resolution makes several different calls fail for a moment.
const GIVE_UP: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum CaptureEvent {
    Frame(Frame),
    /// `ControlMessage::Cursor` or `ControlMessage::CursorShape`. The position
    /// is that of the hot spot, and a new shape comes before its first use.
    Cursor(ControlMessage),
    /// Windows is showing a screen that this process may not capture.
    Protected(bool),
    /// Following frames have this size.
    Resized {
        width: u32,
        height: u32,
    },
    /// Nothing changed within the timeout.
    Idle,
}

/// Captures the primary monitor.
///
/// Frames are not queued: a slow caller gets the latest image, not every one.
pub struct Capturer(Session<Duplicator>);

impl Capturer {
    pub fn new(gpu: &Gpu) -> Result<Self, MediaError> {
        Session::new(Duplicator {
            gpu: gpu.clone(),
            duplication: None,
            size: None,
            cursor: CursorTracker::default(),
        })
        .map(Self)
    }

    /// Waits up to `timeout` for the next change. After an error, build a new
    /// `Capturer`; for `MediaError::DeviceLost`, a new `Gpu` as well.
    pub fn next(&mut self, timeout: Duration) -> Result<CaptureEvent, MediaError> {
        self.0.next(timeout)
    }
}

/// What `Session` needs from the system; tests replace it.
trait Desktop {
    fn open(&mut self) -> Result<(), OpenError>;
    /// Waits for a change and appends what it brought. May append nothing.
    fn poll(
        &mut self,
        timeout: Duration,
        events: &mut VecDeque<CaptureEvent>,
    ) -> Result<(), PollError>;
}

#[derive(Debug)]
enum OpenError {
    Denied,
    Failed(MediaError),
}

#[derive(Debug)]
enum PollError {
    AccessLost,
    Failed(MediaError),
}

enum State {
    Open {
        since: Instant,
    },
    Closed {
        retry_at: Instant,
        failing_since: Option<Instant>,
    },
}

/// Keeps a capture going through resolution changes and protected screens.
struct Session<D> {
    desktop: D,
    state: State,
    protected: bool,
    pending: VecDeque<CaptureEvent>,
}

impl<D: Desktop> Session<D> {
    fn new(mut desktop: D) -> Result<Self, MediaError> {
        let now = Instant::now();
        let (state, protected) = match desktop.open() {
            Ok(()) => (State::Open { since: now }, false),
            Err(OpenError::Denied) => (State::denied(), true),
            Err(OpenError::Failed(e)) => return Err(e),
        };
        let mut pending = VecDeque::new();
        if protected {
            pending.push_back(CaptureEvent::Protected(true));
        }
        Ok(Self {
            desktop,
            state,
            protected,
            pending,
        })
    }

    fn next(&mut self, timeout: Duration) -> Result<CaptureEvent, MediaError> {
        // Capped so that `Duration::MAX` does not overflow the clock.
        let deadline = Instant::now() + timeout.min(MAX_WAIT);
        loop {
            // Nothing is captured while events wait, so none of them gets old.
            if let Some(event) = self.pending.pop_front() {
                return Ok(event);
            }
            match self.state {
                State::Open { since } => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    match self.desktop.poll(left, &mut self.pending) {
                        Ok(()) if self.pending.is_empty() && Instant::now() >= deadline => {
                            return Ok(CaptureEvent::Idle);
                        }
                        Ok(()) => {}
                        Err(PollError::AccessLost) => {
                            // At once, unless access is being lost repeatedly.
                            self.state = State::Closed {
                                retry_at: since + RETRY,
                                failing_since: None,
                            };
                        }
                        Err(PollError::Failed(e)) => return Err(e),
                    }
                }
                State::Closed {
                    retry_at,
                    failing_since,
                } => {
                    let wake = retry_at.min(deadline);
                    thread::sleep(wake.saturating_duration_since(Instant::now()));
                    if retry_at > deadline {
                        return Ok(CaptureEvent::Idle);
                    }
                    self.reopen(failing_since)?;
                }
            }
        }
    }

    fn reopen(&mut self, failing_since: Option<Instant>) -> Result<(), MediaError> {
        let protected = match self.desktop.open() {
            Ok(()) => {
                self.state = State::Open {
                    since: Instant::now(),
                };
                false
            }
            Err(OpenError::Denied) => {
                self.state = State::denied();
                true
            }
            Err(OpenError::Failed(e)) => {
                let now = Instant::now();
                let since = failing_since.unwrap_or(now);
                if e == MediaError::DeviceLost || now - since >= GIVE_UP {
                    return Err(e);
                }
                self.state = State::Closed {
                    retry_at: now + RETRY,
                    failing_since: Some(since),
                };
                return Ok(());
            }
        };
        if protected != self.protected {
            self.protected = protected;
            self.pending.push_back(CaptureEvent::Protected(protected));
        }
        Ok(())
    }
}

impl State {
    fn denied() -> Self {
        Self::Closed {
            retry_at: Instant::now() + RETRY,
            failing_since: None,
        }
    }
}

/// The real desktop, through the Desktop Duplication API.
struct Duplicator {
    gpu: Gpu,
    duplication: Option<IDXGIOutputDuplication>,
    size: Option<(u32, u32)>,
    cursor: CursorTracker,
}

impl Desktop for Duplicator {
    fn open(&mut self) -> Result<(), OpenError> {
        // Windows limits how many exist, so let go of the old one first.
        self.duplication = None;
        self.duplication = Some(self.duplicate()?);
        Ok(())
    }

    fn poll(
        &mut self,
        timeout: Duration,
        events: &mut VecDeque<CaptureEvent>,
    ) -> Result<(), PollError> {
        let Some(duplication) = self.duplication.clone() else {
            return Err(PollError::AccessLost);
        };
        let Some(update) = Update::acquire(&duplication, timeout)? else {
            return Ok(());
        };
        let size = (update.desc.Width, update.desc.Height);
        if self.size.replace(size).is_some_and(|old| old != size) {
            events.push_back(CaptureEvent::Resized {
                width: size.0,
                height: size.1,
            });
        }

        let shape = update.pointer_shape()?;
        let reshaped = shape.is_some();
        if let Some((hot_spot, shape)) = shape {
            let message = self.cursor.reshaped((hot_spot.x, hot_spot.y), shape);
            events.push_back(CaptureEvent::Cursor(message));
        }
        let moved = update.info.LastMouseUpdateTime != 0;
        if moved {
            let pointer = update.info.PointerPosition;
            // Windows only fills in the position of a visible pointer.
            let corner = pointer
                .Visible
                .as_bool()
                .then_some((pointer.Position.x, pointer.Position.y));
            self.cursor.moved(corner);
        }
        if moved || reshaped {
            events.push_back(CaptureEvent::Cursor(self.cursor.position(size)));
        }

        // Without a present time only the pointer changed, or it is the black
        // image that comes first; Windows then sends the whole screen.
        if update.info.LastPresentTime != 0 {
            events.push_back(CaptureEvent::Frame(update.copy(&self.gpu)?));
        }
        Ok(())
    }
}

impl Duplicator {
    fn duplicate(&self) -> Result<IDXGIOutputDuplication, OpenError> {
        let output = self.gpu.output()?;
        // SAFETY: both arguments are live interfaces.
        Ok(unsafe {
            output
                .cast::<IDXGIOutput1>()?
                .DuplicateOutput(&self.gpu.device)
        }?)
    }
}

/// A desktop image on loan from Windows, which must not outlive the loan.
struct Update<'a> {
    info: DXGI_OUTDUPL_FRAME_INFO,
    desc: D3D11_TEXTURE2D_DESC,
    acquired_at: Instant,
    texture: ID3D11Texture2D,
    // Last, so that the texture is dropped before the image is given back.
    loan: Loan<'a>,
}

struct Loan<'a>(&'a IDXGIOutputDuplication);

impl Drop for Loan<'_> {
    fn drop(&mut self) {
        // It fails only if access was lost, which the next acquire reports.
        // SAFETY: a loan exists only while an image is acquired.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

impl<'a> Update<'a> {
    fn acquire(
        duplication: &'a IDXGIOutputDuplication,
        timeout: Duration,
    ) -> Result<Option<Self>, PollError> {
        let deadline = Instant::now() + timeout;
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // Windows could do the waiting, but it holds the lock of the device
        // meanwhile, which stops the encoder in another thread.
        // SAFETY: the out parameters outlive the call.
        while let Err(e) = unsafe { duplication.AcquireNextFrame(0, &mut info, &mut resource) } {
            if e.code() != DXGI_ERROR_WAIT_TIMEOUT {
                return Err(e.into());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            thread::sleep(left.min(POLL));
        }
        let loan = Loan(duplication);
        let acquired_at = Instant::now();
        let texture: ID3D11Texture2D = resource.expect("set on success").cast()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: plain out parameter.
        unsafe { texture.GetDesc(&mut desc) };
        Ok(Some(Self {
            info,
            desc,
            acquired_at,
            texture,
            loan,
        }))
    }

    /// The new pointer shape and its real hot spot, if the shape changed.
    fn pointer_shape(&self) -> Result<Option<(POINT, Shape)>, PollError> {
        let size = self.info.PointerShapeBufferSize;
        if size == 0 {
            return Ok(None);
        }
        let mut data = vec![0u8; size as usize];
        let mut needed = 0;
        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        // SAFETY: `data` has the size given, and the rest are out parameters.
        unsafe {
            self.loan
                .0
                .GetFramePointerShape(size, data.as_mut_ptr().cast(), &mut needed, &mut info)
        }?;
        Ok(Shape::decode(&info, &data).map(|shape| (info.HotSpot, shape)))
    }

    fn copy(&self, gpu: &Gpu) -> Result<Frame, MediaError> {
        let D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: format,
            ..
        } = self.desc;
        let texture = gpu.texture(width, height, format, D3D11_BIND_RENDER_TARGET)?;
        // SAFETY: same device, size and format. The copy is queued before the
        // image is given back, and Windows waits for it.
        unsafe { gpu.context.CopyResource(&texture, &self.texture) };
        Ok(Frame {
            texture,
            width,
            height,
            captured_at: self.acquired_at,
        })
    }
}

impl From<MediaError> for OpenError {
    fn from(e: MediaError) -> Self {
        Self::Failed(e)
    }
}

impl From<windows::core::Error> for OpenError {
    fn from(e: windows::core::Error) -> Self {
        match e.code() {
            E_ACCESSDENIED => Self::Denied,
            _ => Self::Failed(e.into()),
        }
    }
}

impl From<MediaError> for PollError {
    fn from(e: MediaError) -> Self {
        Self::Failed(e)
    }
}

impl From<windows::core::Error> for PollError {
    fn from(e: windows::core::Error) -> Self {
        match e.code() {
            DXGI_ERROR_ACCESS_LOST => Self::AccessLost,
            _ => Self::Failed(e.into()),
        }
    }
}

/// Turns the pointer state that Windows reports into protocol messages.
#[derive(Default)]
struct CursorTracker {
    shape_id: u32,
    /// In real pixels, even if the shape sent was scaled down.
    hot_spot: (i32, i32),
    /// Top left corner of the shape on the screen.
    corner: (i32, i32),
    visible: bool,
}

impl CursorTracker {
    /// `None` when the pointer is hidden or on another monitor.
    fn moved(&mut self, corner: Option<(i32, i32)>) {
        self.visible = corner.is_some();
        self.corner = corner.unwrap_or(self.corner);
    }

    fn reshaped(&mut self, hot_spot: (i32, i32), shape: Shape) -> ControlMessage {
        self.hot_spot = hot_spot;
        self.shape_id = self.shape_id.wrapping_add(1);
        ControlMessage::CursorShape {
            id: self.shape_id,
            w: shape.w,
            h: shape.h,
            hot_x: shape.hot_x,
            hot_y: shape.hot_y,
            rgba: shape.rgba,
        }
    }

    fn position(&self, screen: (u32, u32)) -> ControlMessage {
        // The last pixel is 65535, as in Windows' absolute mouse input.
        let over = |at: i32, side: u32| {
            let last = i64::from(side.max(2)) - 1;
            let at = i64::from(at).clamp(0, last);
            ((at * 65535 + last / 2) / last) as u16
        };
        ControlMessage::Cursor {
            x: over(self.corner.0 + self.hot_spot.0, screen.0),
            y: over(self.corner.1 + self.hot_spot.1, screen.1),
            visible: self.visible,
            shape_id: self.shape_id,
        }
    }
}

const CLEAR: [u8; 4] = [0, 0, 0, 0];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// A pointer image within the protocol's limits.
#[derive(Debug, PartialEq, Eq)]
struct Shape {
    w: u16,
    h: u16,
    hot_x: u16,
    hot_y: u16,
    rgba: Vec<u8>,
}

impl Shape {
    /// `None` if the description is unknown or does not match the data.
    fn decode(info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, data: &[u8]) -> Option<Self> {
        let kind = DXGI_OUTDUPL_POINTER_SHAPE_TYPE(info.Type as i32);
        let monochrome = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
        let (w, pitch) = (info.Width as usize, info.Pitch as usize);
        // A monochrome shape is two masks, one above the other.
        let h = info.Height as usize / if monochrome { 2 } else { 1 };
        let row = if monochrome { w.div_ceil(8) } else { w * 4 };
        if w == 0 || h == 0 || pitch < row || data.len() < pitch * info.Height as usize {
            return None;
        }

        // `None` marks a pixel that inverts the screen behind it.
        let pixel = |x: usize, y: usize| -> Option<[u8; 4]> {
            if monochrome {
                let bit = |y: usize| data[y * pitch + x / 8] & (0x80 >> (x % 8)) != 0;
                return match (bit(y), bit(y + h)) {
                    (false, false) => Some(BLACK),
                    (false, true) => Some(WHITE),
                    (true, false) => Some(CLEAR),
                    (true, true) => None,
                };
            }
            let p = y * pitch + x * 4;
            let [b, g, r, a] = [data[p], data[p + 1], data[p + 2], data[p + 3]];
            if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR {
                return Some([r, g, b, a]);
            }
            // Masked colour: replace the screen, or combine with it by XOR.
            match (a, [r, g, b]) {
                (0, _) => Some([r, g, b, 255]),
                (_, [0, 0, 0]) => Some(CLEAR),
                _ => None,
            }
        };
        if !monochrome
            && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR
            && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
        {
            return None;
        }
        let pixels: Vec<_> = (0..w * h).map(|i| pixel(i % w, i / w)).collect();
        let rgba = outline_inverted(&pixels, w);
        Some(Self::fit(&rgba, w, h, info.HotSpot.x, info.HotSpot.y))
    }

    /// Scales the image down to `MAX_CURSOR_SIDE` if it is larger.
    fn fit(pixels: &[[u8; 4]], w: usize, h: usize, hot_x: i32, hot_y: i32) -> Self {
        let max = usize::from(MAX_CURSOR_SIDE);
        let longest = w.max(h).max(max);
        let (out_w, out_h) = ((w * max / longest).max(1), (h * max / longest).max(1));
        // The source pixels that make up pixel `i` of the output.
        let span = |i: usize, from: usize, to: usize| i * from / to..(i + 1) * from / to;
        let mut rgba = Vec::with_capacity(out_w * out_h * 4);
        for y in 0..out_h {
            for x in 0..out_w {
                // Weighted by alpha, or clear pixels would darken the edges.
                let (mut colour, mut alpha, mut count) = ([0usize; 3], 0, 0);
                for sy in span(y, h, out_h) {
                    for sx in span(x, w, out_w) {
                        let [r, g, b, a] = pixels[sy * w + sx].map(usize::from);
                        for (sum, c) in colour.iter_mut().zip([r, g, b]) {
                            *sum += c * a;
                        }
                        alpha += a;
                        count += 1;
                    }
                }
                rgba.extend(colour.map(|c| c.checked_div(alpha).unwrap_or(0) as u8));
                rgba.push((alpha / count) as u8);
            }
        }
        let hot = |at: i32, from: usize, to: usize| {
            (at.clamp(0, from as i32 - 1) as usize * to / from) as u16
        };
        Self {
            w: out_w as u16,
            h: out_h as u16,
            hot_x: hot(hot_x, w, out_w),
            hot_y: hot(hot_y, h, out_h),
            rgba,
        }
    }
}

/// Inverting the screen is not possible in a plain image. Those pixels, such as
/// the text pointer's, turn black with a white outline to show on any colour.
fn outline_inverted(pixels: &[Option<[u8; 4]>], w: usize) -> Vec<[u8; 4]> {
    let h = pixels.len() / w;
    let touches_inverted = |x: usize, y: usize| {
        (y.saturating_sub(1)..(y + 2).min(h))
            .any(|y| (x.saturating_sub(1)..(x + 2).min(w)).any(|x| pixels[y * w + x].is_none()))
    };
    pixels
        .iter()
        .enumerate()
        .map(|(i, pixel)| match *pixel {
            None => BLACK,
            Some(CLEAR) if touches_inverted(i % w, i / w) => WHITE,
            Some(colour) => colour,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays back scripted results; when they run out, access is still denied
    /// and an open desktop never changes.
    #[derive(Default)]
    struct Fake {
        opens: VecDeque<Result<(), OpenError>>,
        polls: VecDeque<Result<Vec<CaptureEvent>, PollError>>,
        opened_at: Vec<Instant>,
    }

    impl Desktop for Fake {
        fn open(&mut self) -> Result<(), OpenError> {
            self.opened_at.push(Instant::now());
            self.opens.pop_front().unwrap_or(Err(OpenError::Denied))
        }

        fn poll(
            &mut self,
            timeout: Duration,
            events: &mut VecDeque<CaptureEvent>,
        ) -> Result<(), PollError> {
            match self.polls.pop_front() {
                Some(result) => result.map(|new| events.extend(new)),
                None => {
                    thread::sleep(timeout);
                    Ok(())
                }
            }
        }
    }

    fn failed() -> OpenError {
        OpenError::Failed(MediaError::NoPrimaryMonitor)
    }

    fn resized() -> CaptureEvent {
        CaptureEvent::Resized {
            width: 2,
            height: 2,
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn protected_screen_is_reported_once_each_way() {
        let mut s = Session::new(Fake {
            opens: [
                Ok(()),
                Err(OpenError::Denied),
                Err(OpenError::Denied),
                Ok(()),
            ]
            .into(),
            polls: [Err(PollError::AccessLost), Ok(vec![resized()])].into(),
            ..Default::default()
        })
        .unwrap();
        let second = Duration::from_secs(1);
        assert!(matches!(s.next(second), Ok(CaptureEvent::Protected(true))));
        assert!(matches!(s.next(ms(20)), Ok(CaptureEvent::Idle)));
        assert!(matches!(s.next(second), Ok(CaptureEvent::Protected(false))));
        assert!(matches!(s.next(second), Ok(CaptureEvent::Resized { .. })));
        let at = &s.desktop.opened_at;
        assert_eq!(at.len(), 4);
        for pair in at[1..].windows(2) {
            assert!(pair[1] - pair[0] >= RETRY);
        }
    }

    #[test]
    fn can_start_on_a_protected_screen() {
        let mut s = Session::new(Fake::default()).unwrap();
        assert!(matches!(s.next(ms(0)), Ok(CaptureEvent::Protected(true))));
        assert!(matches!(s.next(ms(0)), Ok(CaptureEvent::Idle)));
    }

    #[test]
    fn accepts_any_timeout() {
        let mut s = Session::new(Fake {
            opens: [Ok(())].into(),
            polls: [Ok(vec![resized()])].into(),
            ..Default::default()
        })
        .unwrap();
        assert!(matches!(
            s.next(Duration::MAX),
            Ok(CaptureEvent::Resized { .. })
        ));
    }

    #[test]
    fn access_lost_without_denial_is_silent() {
        let mut s = Session::new(Fake {
            opens: [Ok(()), Err(failed()), Ok(())].into(),
            polls: [Err(PollError::AccessLost), Ok(vec![resized()])].into(),
            ..Default::default()
        })
        .unwrap();
        assert!(matches!(
            s.next(Duration::from_secs(2)),
            Ok(CaptureEvent::Resized { .. })
        ));
    }

    #[test]
    fn lasting_failures_end_the_capture() {
        let mut s = Session::new(Fake {
            opens: [Ok(()), Err(failed()), Err(failed())].into(),
            polls: [Err(PollError::AccessLost)].into(),
            ..Default::default()
        })
        .unwrap();
        assert!(matches!(s.next(ms(100)), Ok(CaptureEvent::Idle)));
        let State::Closed { failing_since, .. } = &mut s.state else {
            panic!("should be closed");
        };
        *failing_since = Some(Instant::now() - GIVE_UP);
        assert!(matches!(
            s.next(Duration::from_secs(1)),
            Err(MediaError::NoPrimaryMonitor)
        ));
    }

    #[test]
    fn a_lost_device_is_not_retried() {
        let lost = || OpenError::Failed(MediaError::DeviceLost);
        let mut s = Session::new(Fake {
            opens: [Ok(()), Err(lost())].into(),
            polls: [Err(PollError::AccessLost)].into(),
            ..Default::default()
        })
        .unwrap();
        assert!(matches!(
            s.next(Duration::from_secs(1)),
            Err(MediaError::DeviceLost)
        ));
        let start = Session::new(Fake {
            opens: [Err(lost())].into(),
            ..Default::default()
        });
        assert!(matches!(start, Err(MediaError::DeviceLost)));
    }

    #[test]
    fn repeated_losses_do_not_spin() {
        let mut s = Session::new(Fake {
            opens: (0..1000).map(|_| Ok(())).collect(),
            polls: (0..1000).map(|_| Err(PollError::AccessLost)).collect(),
            ..Default::default()
        })
        .unwrap();
        assert!(matches!(s.next(ms(500)), Ok(CaptureEvent::Idle)));
        assert!(s.desktop.opened_at.len() <= 4);
    }

    #[test]
    #[ignore = "hardware"]
    fn the_real_capture_survives_losing_access() {
        crate::declare_dpi_awareness().unwrap();
        let mut capturer = Capturer::new(&Gpu::primary().unwrap()).unwrap();
        for _ in 0..3 {
            capturer.0.state = State::Closed {
                retry_at: Instant::now(),
                failing_since: None,
            };
            capturer.0.pending.clear();
            let started = Instant::now();
            loop {
                assert!(started.elapsed() < Duration::from_secs(1), "no frame");
                match capturer.next(ms(50)).unwrap() {
                    CaptureEvent::Frame(_) => break,
                    CaptureEvent::Protected(_) | CaptureEvent::Resized { .. } => {
                        panic!("nothing changed")
                    }
                    _ => {}
                }
            }
        }
    }

    fn info(
        kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE,
        width: u32,
        height: u32,
        pitch: u32,
        hot: (i32, i32),
    ) -> DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: kind.0 as u32,
            Width: width,
            Height: height,
            Pitch: pitch,
            HotSpot: POINT { x: hot.0, y: hot.1 },
        }
    }

    #[test]
    fn colour_shape_becomes_rgba() {
        // Rows are 12 bytes apart, with 4 of padding.
        let data = [
            3, 2, 1, 255, 6, 5, 4, 128, 9, 9, 9, 9, //
            0, 0, 0, 0, 30, 20, 10, 255, 9, 9, 9, 9,
        ];
        let i = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, 2, 2, 12, (1, 0));
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!((s.w, s.h, s.hot_x, s.hot_y), (2, 2, 1, 0));
        assert_eq!(
            s.rgba,
            [1, 2, 3, 255, 4, 5, 6, 128, 0, 0, 0, 0, 10, 20, 30, 255]
        );
    }

    #[test]
    fn masked_colour_shape_replaces_keeps_or_inverts() {
        let data = [
            3, 2, 1, 0, // replaces the screen
            0, 0, 0, 255, // XOR with black: unchanged
            0, 0, 0, 255, // same, next to an inverted pixel
            255, 255, 255, 255, // XOR with white: inverted
        ];
        let i = info(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
            4,
            1,
            16,
            (0, 0),
        );
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!(s.rgba, [[1, 2, 3, 255], CLEAR, WHITE, BLACK].concat());
    }

    #[test]
    fn monochrome_shape_covers_the_four_cases() {
        // 10 x 1 pixels: the AND row, then the XOR row, of 2 bytes each.
        // Pixels: black, white, clear x6, inverted, clear.
        let data = [0b0011_1111, 0b1100_0000, 0b0100_0000, 0b1000_0000];
        let i = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, 10, 2, 2, (8, 0));
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!((s.w, s.h, s.hot_x, s.hot_y), (10, 1, 8, 0));
        let c = CLEAR;
        assert_eq!(
            s.rgba,
            [BLACK, WHITE, c, c, c, c, c, WHITE, BLACK, WHITE].concat()
        );
    }

    #[test]
    fn large_shape_shrinks_with_its_hot_spot() {
        let data = [10, 20, 30, 255].repeat(96 * 64);
        let i = info(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
            96,
            64,
            96 * 4,
            (95, 32),
        );
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!((s.w, s.h, s.hot_x, s.hot_y), (48, 32, 47, 16));
        assert_eq!(s.rgba, [30, 20, 10, 255].repeat(48 * 32));
    }

    #[test]
    fn shrinking_does_not_darken_edges() {
        // Every 2 x 2 block has two opaque white pixels and two clear ones.
        let data = [255, 255, 255, 255, 0, 0, 0, 0].repeat(48 * 96);
        let i = info(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
            96,
            96,
            96 * 4,
            (0, 0),
        );
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!(s.rgba, [255, 255, 255, 127].repeat(48 * 48));
    }

    #[test]
    fn malformed_shapes_are_ignored() {
        let colour = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR;
        let decode = |i, len| Shape::decode(&i, &vec![0; len]);
        assert_eq!(decode(info(colour, 0, 4, 16, (0, 0)), 64), None);
        assert_eq!(decode(info(colour, 4, 4, 16, (0, 0)), 63), None);
        assert_eq!(decode(info(colour, 4, 4, 8, (0, 0)), 64), None);
        let unknown = DXGI_OUTDUPL_POINTER_SHAPE_TYPE(9);
        assert_eq!(decode(info(unknown, 4, 4, 16, (0, 0)), 64), None);
        let mono = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
        assert_eq!(decode(info(mono, 8, 1, 1, (0, 0)), 8), None);
    }

    fn tiny_shape() -> Shape {
        Shape {
            w: 1,
            h: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: BLACK.to_vec(),
        }
    }

    #[test]
    fn cursor_position_is_the_hot_spot_over_the_screen() {
        let mut c = CursorTracker::default();
        c.reshaped((3, 4), tiny_shape());
        let at = |c: &CursorTracker| match c.position((1920, 1080)) {
            ControlMessage::Cursor { x, y, .. } => (x, y),
            other => panic!("{other:?}"),
        };
        c.moved(Some((-3, -4)));
        assert_eq!(at(&c), (0, 0));
        c.moved(Some((1916, 1075)));
        assert_eq!(at(&c), (65535, 65535));
        // Past the edges, as while changing monitors.
        c.moved(Some((-50, 5000)));
        assert_eq!(at(&c), (0, 65535));
    }

    #[test]
    fn hidden_cursor_keeps_its_last_position() {
        let mut c = CursorTracker::default();
        c.moved(Some((1919, 0)));
        c.moved(None);
        assert_eq!(
            c.position((1920, 1080)),
            ControlMessage::Cursor {
                x: 65535,
                y: 0,
                visible: false,
                shape_id: 0
            }
        );
    }

    #[test]
    fn each_shape_gets_its_own_id() {
        let mut c = CursorTracker::default();
        for expected in 1..=2 {
            let ControlMessage::CursorShape { id, .. } = c.reshaped((0, 0), tiny_shape()) else {
                panic!("not a shape");
            };
            assert_eq!(id, expected);
            assert!(matches!(
                c.position((10, 10)),
                ControlMessage::Cursor { shape_id, .. } if shape_id == expected
            ));
        }
    }
}
