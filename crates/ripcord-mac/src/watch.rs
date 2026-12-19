//! The watcher: a listen-only event tap that reports the user's own mouse and keyboard input.
//!
//! Ripcord's events carry [`SYNTHETIC_TAG`]; anything without the tag is the user (or another
//! program) and must freeze the session. The tap only listens. It cannot change or block input.

use crate::SYNTHETIC_TAG;
use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy,
    CGEventType,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    MouseMove,
    MouseButton,
    Scroll,
    Key,
}

#[derive(Debug, Clone, Copy)]
pub struct PhysicalInput {
    pub kind: InputKind,
    /// When the callback ran.
    pub seen_at: Instant,
    /// Time from the event's own timestamp to the callback. `None` when the event carried no
    /// usable timestamp.
    pub delay: Option<Duration>,
    /// When the halt flags were raised, which is the moment the hands stop posting input.
    pub halted_at: Instant,
}

struct Context {
    tx: Sender<PhysicalInput>,
    seen: Arc<AtomicBool>,
    halt: Vec<Arc<AtomicBool>>,
    synthetic: Arc<AtomicU64>,
    /// Until this moment on the [`uptime_ns`] clock, only a new key press or click counts.
    quiet_until: Arc<AtomicU64>,
    tap: RefCell<Option<CFRetained<CFMachPort>>>,
}

/// Nanoseconds on the clock event timestamps use: time since boot, not counting sleep.
fn uptime_ns() -> u64 {
    extern "C" {
        fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
    }
    // SAFETY: no preconditions.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

unsafe extern "C-unwind" fn on_event(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    let now = uptime_ns();
    let seen_at = Instant::now();
    // SAFETY: `info` is the `Context` leaked in `Watcher::start`, alive until the thread ends.
    let ctx = unsafe { &*(info as *const Context) };
    // SAFETY: the window server hands us a live event for the duration of the callback.
    let ev = unsafe { event.as_ref() };

    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(tap) = ctx.tap.borrow().as_deref() {
            CGEvent::tap_enable(tap, true);
        }
        return event.as_ptr();
    }
    if CGEvent::integer_value_field(Some(ev), CGEventField::EventSourceUserData) == SYNTHETIC_TAG {
        ctx.synthetic.fetch_add(1, Ordering::Relaxed);
        return event.as_ptr();
    }
    // The tail of a gesture the user made to start or release work: the key coming back up, the
    // pointer drifting off the button. A new press is deliberate and always counts.
    let press = matches!(
        kind,
        CGEventType::KeyDown
            | CGEventType::LeftMouseDown
            | CGEventType::RightMouseDown
            | CGEventType::OtherMouseDown
    );
    if !press && now < ctx.quiet_until.load(Ordering::Relaxed) {
        return event.as_ptr();
    }
    let kind = match kind {
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => InputKind::MouseMove,
        CGEventType::ScrollWheel => InputKind::Scroll,
        CGEventType::KeyDown | CGEventType::KeyUp | CGEventType::FlagsChanged => InputKind::Key,
        _ => InputKind::MouseButton,
    };
    // Raise the flags first: they are what stops the hands.
    ctx.seen.store(true, Ordering::SeqCst);
    for flag in &ctx.halt {
        flag.store(true, Ordering::SeqCst);
    }
    let halted_at = Instant::now();
    let stamp = CGEvent::timestamp(Some(ev));
    let delay = (stamp != 0 && stamp <= now).then(|| Duration::from_nanos(now - stamp));
    let _ = ctx.tx.send(PhysicalInput {
        kind,
        seen_at,
        delay,
        halted_at,
    });
    event.as_ptr()
}

struct LoopHandle(CFRetained<CFRunLoop>);
// SAFETY: the only thing done with the run loop from another thread is `CFRunLoopStop`, which is
// documented as thread safe.
unsafe impl Send for LoopHandle {}

pub struct Watcher {
    events: Receiver<PhysicalInput>,
    seen: Arc<AtomicBool>,
    synthetic: Arc<AtomicU64>,
    quiet_until: Arc<AtomicU64>,
    run_loop: Option<LoopHandle>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    /// Start watching. Every flag in `halt` is set the moment untagged input is seen: pass
    /// [`crate::input::MacHands::halt_flag`] so the hands stop on their own.
    ///
    /// Fails when the system refuses the tap, which means the process lacks the Accessibility
    /// (or Input Monitoring) permission.
    pub fn start(halt: Vec<Arc<AtomicBool>>) -> Result<Self, String> {
        let (tx, events) = mpsc::channel();
        let seen = Arc::new(AtomicBool::new(false));
        let synthetic = Arc::new(AtomicU64::new(0));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<LoopHandle, String>>();
        let quiet_until = Arc::new(AtomicU64::new(0));
        let (seen_in, synthetic_in, quiet_in) = (seen.clone(), synthetic.clone(), quiet_until.clone());

        let thread = std::thread::Builder::new()
            .name("ripcord-watch".into())
            .spawn(move || {
                crate::interactive_thread();
                let ctx: *mut Context = Box::into_raw(Box::new(Context {
                    tx,
                    seen: seen_in,
                    halt,
                    synthetic: synthetic_in,
                    quiet_until: quiet_in,
                    tap: RefCell::new(None),
                }));
                let mask: u64 = [1u32, 2, 3, 4, 5, 6, 7, 10, 11, 12, 22, 25, 26, 27]
                    .iter()
                    .fold(0, |m, t| m | (1u64 << t));
                // SAFETY: the callback matches the required signature and `ctx` outlives the tap.
                let tap = unsafe {
                    CGEvent::tap_create(
                        CGEventTapLocation::SessionEventTap,
                        CGEventTapPlacement::HeadInsertEventTap,
                        CGEventTapOptions::ListenOnly,
                        mask,
                        Some(on_event),
                        ctx.cast(),
                    )
                };
                let Some(tap) = tap else {
                    // SAFETY: nothing else holds the context.
                    drop(unsafe { Box::from_raw(ctx) });
                    let _ = ready_tx.send(Err(
                        "the system refused the event tap: this process needs the Accessibility permission"
                            .into(),
                    ));
                    return;
                };
                let (Some(source), Some(run_loop)) = (
                    CFMachPort::new_run_loop_source(None, Some(&tap), 0),
                    CFRunLoop::current(),
                ) else {
                    // SAFETY: the tap was never scheduled, so the callback cannot run.
                    drop(unsafe { Box::from_raw(ctx) });
                    let _ = ready_tx.send(Err("could not schedule the event tap".into()));
                    return;
                };
                // SAFETY: reading an immutable system constant.
                let modes = unsafe { kCFRunLoopCommonModes };
                run_loop.add_source(Some(&source), modes);
                CGEvent::tap_enable(&tap, true);
                // SAFETY: only this thread touches the cell, here and in the callback.
                unsafe { (*ctx).tap.replace(Some(tap.clone())) };
                let _ = ready_tx.send(Ok(LoopHandle(run_loop.clone())));
                CFRunLoop::run();
                CGEvent::tap_enable(&tap, false);
                run_loop.remove_source(Some(&source), modes);
                tap.invalidate();
                // SAFETY: the tap is off and the run loop has stopped; no callback can run now.
                drop(unsafe { Box::from_raw(ctx) });
            })
            .map_err(|e| format!("could not start the watcher thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(run_loop)) => Ok(Self {
                events,
                seen,
                synthetic,
                quiet_until,
                run_loop: Some(run_loop),
                thread: Some(thread),
            }),
            Ok(Err(why)) => Err(why),
            Err(_) => Err("the watcher thread did not start".into()),
        }
    }

    /// Untagged input events, oldest first.
    pub fn events(&self) -> &Receiver<PhysicalInput> {
        &self.events
    }

    /// True once any untagged input has been seen since the last [`Watcher::clear`].
    pub fn seen(&self) -> bool {
        self.seen.load(Ordering::SeqCst)
    }

    /// Forget what was seen, and throw away queued events. Does not reset the halt flags: lifting
    /// a freeze is the session's decision.
    pub fn clear(&self) {
        while self.events.try_recv().is_ok() {}
        self.seen.store(false, Ordering::SeqCst);
    }

    /// For this long, let movement, scrolling and released keys and buttons pass unseen. A key
    /// press or a click still counts. For the moment after the user starts or releases work by
    /// hand, when the rest of that gesture is still arriving.
    pub fn quiet_for(&self, tail: Duration) {
        let until = uptime_ns().saturating_add(u64::try_from(tail.as_nanos()).unwrap_or(u64::MAX));
        self.quiet_until.store(until, Ordering::Relaxed);
    }

    /// How many of Ripcord's own (tagged) events passed through the tap.
    pub fn synthetic_seen(&self) -> u64 {
        self.synthetic.load(Ordering::Relaxed)
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(run_loop) = self.run_loop.take() {
            run_loop.0.stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Helpers for measuring the watcher without a person at the keyboard.
pub mod probe {
    use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton};

    /// Post one untagged mouse-moved event at the pointer's current position. The pointer does
    /// not move, and nothing is clicked or typed. To the watcher it looks like the user's input,
    /// which is the point: it stands in for a real mouse in latency measurements.
    pub fn post_untagged_pointer_event() -> Result<(), String> {
        let here = CGEvent::new(None).ok_or("could not read the pointer position")?;
        let at = CGEvent::location(Some(&here));
        let event = CGEvent::new_mouse_event(None, CGEventType::MouseMoved, at, CGMouseButton::Left)
            .ok_or("could not create a mouse event")?;
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        Ok(())
    }
}
