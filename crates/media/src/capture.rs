use std::collections::VecDeque;
use std::ops::BitOr;
use std::thread;
use std::time::{Duration, Instant};

use nx_protocol::ControlMessage;
use windows::Win32::Foundation::{E_ACCESSDENIED, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_TEXTURE2D_DESC, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, DXGI_OUTDUPL_POINTER_SHAPE_INFO, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::core::Interface;

use crate::cursor::{CursorTracker, Shape};
use crate::{Frame, Gpu, MediaError, Places, Rotation};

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
    Frame {
        frame: Frame,
        /// What has been drawn again since the one before. Some programs always
        /// draw their whole window.
        changed: Places,
    },
    /// `ControlMessage::Cursor` or `ControlMessage::CursorShape`. The position
    /// is that of the hot spot. A shape comes before its first use, and again
    /// only if meanwhile its slot has had another one.
    Cursor(ControlMessage),
    /// Windows is showing a screen that this process may not capture.
    Protected(bool),
    /// Following frames have this size.
    Resized { width: u32, height: u32 },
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
            rotation: Rotation::None,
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
    rotation: Rotation,
    /// As seen on the monitor, like everything this sends.
    size: Option<(u32, u32)>,
    cursor: CursorTracker,
}

impl Desktop for Duplicator {
    fn open(&mut self) -> Result<(), OpenError> {
        // Windows limits how many exist, so let go of the old one first.
        self.duplication = None;
        let duplication = self.duplicate()?;
        // Rotating the monitor ends the duplication, so this stays true.
        // SAFETY: no pointers involved.
        self.rotation = unsafe { duplication.GetDesc() }.Rotation.into();
        self.duplication = Some(duplication);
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
        let size = self.rotation.turn((update.desc.Width, update.desc.Height));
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
            events.extend(message.map(CaptureEvent::Cursor));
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
            events.push_back(CaptureEvent::Frame {
                changed: update.changed(),
                frame: update.copy(&self.gpu, self.rotation)?,
            });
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

    /// What has been drawn again. The whole screen if Windows does not say.
    fn changed(&self) -> Places {
        let screen = (self.desc.Width, self.desc.Height);
        let touched = |r: RECT| {
            let [left, top, right, bottom] =
                [r.left, r.top, r.right, r.bottom].map(|side| side.max(0) as u32);
            Places::touched(left..right, top..bottom, screen)
        };
        // If access was lost, the next acquire reports it.
        let areas = self.changed_areas().unwrap_or_default();
        let changed = areas.into_iter().map(touched);
        match changed.fold(Places::default(), Places::bitor) {
            nowhere if nowhere.count() == 0 => Places::ALL,
            somewhere => somewhere,
        }
    }

    /// Where there is something that has moved, or that is different.
    fn changed_areas(&self) -> windows::core::Result<Vec<RECT>> {
        // For both together, so enough for any of the two.
        let size = self.info.TotalMetadataBufferSize;
        let room = |each: usize| (size as usize).div_ceil(each);
        let mut moves = vec![Default::default(); room(size_of::<DXGI_OUTDUPL_MOVE_RECT>())];
        let mut areas = vec![RECT::default(); room(size_of::<RECT>())];
        let (mut moves_size, mut areas_size) = (0, 0);
        // SAFETY: the buffers have at least the size given, and the rest are out
        // parameters.
        unsafe {
            self.loan
                .0
                .GetFrameMoveRects(size, moves.as_mut_ptr(), &mut moves_size)?;
            self.loan
                .0
                .GetFrameDirtyRects(size, areas.as_mut_ptr(), &mut areas_size)?;
        }
        areas.truncate(areas_size as usize / size_of::<RECT>());
        moves.truncate(moves_size as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
        areas.extend(moves.iter().map(|moved| moved.DestinationRect));
        Ok(areas)
    }

    fn copy(&self, gpu: &Gpu, rotation: Rotation) -> Result<Frame, MediaError> {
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
        let (width, height) = rotation.turn((width, height));
        Ok(Frame {
            texture,
            width,
            height,
            rotation,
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
                    CaptureEvent::Frame { .. } => break,
                    CaptureEvent::Protected(_) | CaptureEvent::Resized { .. } => {
                        panic!("nothing changed")
                    }
                    _ => {}
                }
            }
        }
    }
}
