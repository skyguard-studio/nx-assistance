//! Measures the delay between a click of the technician and seeing its effect,
//! with both sides in this PC and through the real path: data channel, window
//! that paints itself, capture, H.264, WebRTC and the viewer of the
//! technician's application in WebView2.
//!
//! `latency-probe <profile>` opens small windows for less than a minute and
//! prints a JSON. See `docs/mediciones/etapa-1.md` for how to build it, and for
//! what its numbers leave out.

mod host;
mod profile;
mod report;
mod window;

use std::process::ExitCode;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use nx_media::{CaptureEvent, Capturer, Gpu, MediaError, declare_dpi_awareness};
use serde_json::{Value, json};
use tauri::{AppHandle, PhysicalPosition, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

use crate::host::Host;
use crate::profile::{PROFILES, Plan, Profile, Rgb};
use crate::report::{PageReport, round};

/// Longer than any run that works: nothing may stay open.
const PATIENCE: Duration = Duration::from_secs(75);
/// How long the cost of a still screen is measured.
const STILL_FOR: Duration = Duration::from_secs(20);

struct Probe {
    profile: Profile,
    /// Zero of the clock that the page asks for.
    epoch: Instant,
    host: Mutex<Option<Host>>,
}

impl Probe {
    fn plan(&self) -> Plan {
        self.profile.plan(window::target_centre())
    }

    fn take_host(&self) -> Option<Host> {
        self.host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

#[tauri::command]
fn plan(probe: State<Probe>) -> Plan {
    probe.plan()
}

/// Time of the host, in ms.
#[tauri::command]
fn clock(probe: State<Probe>) -> f64 {
    probe.epoch.elapsed().as_secs_f64() * 1000.0
}

#[tauri::command]
async fn connect(probe: State<'_, Probe>, offer: String) -> Result<String, String> {
    let (host, answer) = Host::start(&probe.profile, &offer).await?;
    *probe.host.lock().unwrap_or_else(PoisonError::into_inner) = Some(host);
    Ok(answer)
}

#[tauri::command]
fn paint(probe: State<Probe>, colour: Rgb) {
    if let Some(host) = &*probe.host.lock().unwrap_or_else(PoisonError::into_inner) {
        host.paint(colour);
    }
}

/// Colour that the monitor gets where the viewer shows the centre of the target.
#[tauri::command]
fn shown(probe: State<Probe>, window: WebviewWindow) -> Result<Rgb, String> {
    let corner = window.inner_position().map_err(|e| e.to_string())?;
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let [x, y] = probe.plan().target;
    let place = |at: u16, length: u32| (u32::from(at) * length / 65535) as i32;
    Ok(window::screen_colour(
        corner.x + place(x, size.width),
        corner.y + place(y, size.height),
    ))
}

#[tauri::command]
async fn finish(app: AppHandle, probe: State<'_, Probe>, report: PageReport) -> Result<(), String> {
    let host = probe.take_host().ok_or("not connected")?;
    let record = host.finish().await?;
    let result = report::build(&probe.profile, &probe.plan(), probe.epoch, &report, &record);
    println!("{result:#}");
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn fail(app: AppHandle, probe: State<'_, Probe>, reason: String) -> Result<(), String> {
    eprintln!("failed: {reason}");
    if let Some(host) = probe.take_host()
        && let Err(e) = host.finish().await
    {
        eprintln!("the host failed too: {e}");
    }
    app.exit(1);
    Ok(())
}

fn measure_delay(profile: Profile) -> tauri::Result<()> {
    thread::spawn(|| {
        thread::sleep(PATIENCE);
        eprintln!("failed: it took too long");
        std::process::exit(1);
    });
    tauri::Builder::default()
        .manage(Probe {
            profile,
            epoch: Instant::now(),
            host: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            plan, clock, connect, paint, shown, finish, fail
        ])
        .setup(move |app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("latency-probe")
                .inner_size(480.0, 270.0)
                .decorations(false)
                .resizable(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(false)
                // Leaves it out of the capture. With two PCs it would not be on
                // the screen of the client, and here it would show itself.
                .content_protected(!profile.colours)
                .build()?
                .set_position(PhysicalPosition::<i32>::from(window::VIEWER))?;
            Ok(())
        })
        .run(tauri::generate_context!())
}

/// CPU time used by this process so far.
fn cpu_time() -> windows::core::Result<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, ended, kernel, user] = &mut times;
    // SAFETY: the handle is a constant and the out parameters outlive the call.
    unsafe { GetProcessTimes(GetCurrentProcess(), created, ended, kernel, user) }?;
    let units = |t: &FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Ok(Duration::from_nanos(
        100 * (units(&times[2]) + units(&times[3])),
    ))
}

/// CPU that waiting for changes takes when there are none.
fn measure_still_capture() -> Result<Value, MediaError> {
    let mut capturer = Capturer::new(&Gpu::primary()?)?;
    // The first image and the shape of the cursor always come.
    let ready_at = Instant::now() + Duration::from_secs(1);
    while Instant::now() < ready_at {
        capturer.next(Duration::from_millis(50))?;
    }
    let (started, cpu) = (Instant::now(), cpu_time()?);
    let (mut frames, mut cursor) = (0, 0);
    while started.elapsed() < STILL_FOR {
        match capturer.next(Duration::from_millis(50))? {
            CaptureEvent::Frame { .. } => frames += 1,
            CaptureEvent::Cursor(_) => cursor += 1,
            _ => {}
        }
    }
    let (elapsed, used) = (started.elapsed(), cpu_time()? - cpu);
    let share = used.as_secs_f64() / elapsed.as_secs_f64() * 100.0;
    Ok(json!({
        "profile": "still-capture",
        "seconds": round(elapsed.as_secs_f64()),
        "cpuMs": round(used.as_secs_f64() * 1000.0),
        "percentOfOneCore": (share * 100.0).round() / 100.0,
        // Neither is zero if somebody was using the PC.
        "imagesMeanwhile": frames,
        "cursorChangesMeanwhile": cursor,
    }))
}

fn main() -> ExitCode {
    // Before any window, so that every position is in physical pixels.
    if let Err(e) = declare_dpi_awareness() {
        eprintln!("failed: {e}");
        return ExitCode::FAILURE;
    }
    let wanted = std::env::args().nth(1).unwrap_or_default();
    let result = if wanted == "still-capture" {
        measure_still_capture()
            .map(|result| println!("{result:#}"))
            .map_err(|e| e.to_string())
    } else if let Some(profile) = PROFILES.into_iter().find(|p| p.name == wanted) {
        measure_delay(profile).map_err(|e| e.to_string())
    } else {
        let names = PROFILES.map(|p| p.name).join("|");
        Err(format!("usage: latency-probe <{names}|still-capture>"))
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("failed: {e}");
            ExitCode::FAILURE
        }
    }
}
