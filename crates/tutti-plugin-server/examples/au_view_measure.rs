//! Measures what the view of an Audio Unit in a process of its own does inside a window of this
//! program. For the page of in-app editors; not for merging.
//!
//! `cargo run -p tutti-plugin-server --features au --example au_view_measure`, on a Mac with a
//! window server.
//! It plays no sound and opens no audio device. Each step runs in a child of its own, so that a
//! crash is one step's. The only process it kills is the one that appeared when the child loaded
//! its unit, and only when exactly one appeared.

#![allow(
    unsafe_code,
    reason = "a measuring program: AppKit and the run loop, called as they are"
)]

fn main() {
    #[cfg(target_os = "macos")]
    measure::main();
}

#[cfg(target_os = "macos")]
mod measure {
    use std::collections::BTreeSet;
    use std::ffi::{CStr, c_void};
    use std::process::Command;
    use std::ptr::{self, NonNull};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use block2::RcBlock;
    use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetValueAtIndex};
    use core_foundation_sys::base::{CFRelease, kCFAllocatorDefault};
    use core_foundation_sys::runloop::{
        CFRunLoopActivity, CFRunLoopAddObserver, CFRunLoopCopyAllModes, CFRunLoopCopyCurrentMode,
        CFRunLoopGetCurrent, CFRunLoopObserverCreate, CFRunLoopObserverRef,
        kCFRunLoopAllActivities, kCFRunLoopCommonModes,
    };
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEventMask, NSView,
        NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSNotification, NSNotificationCenter, NSPoint, NSRect,
        NSSize, NSString,
    };
    use raw_window_handle::{
        AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
    };
    use tutti_au::tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
    use tutti_au::tutti_units::{Frame, SampleRate, Samples};
    use tutti_au::{
        AudioBufferMut, AudioUnitProcess, Component, ComponentId, FourCc, Host, Plugin, Process,
        Processor, State, View, ViewSize, component_type, tutti_rt_main_thread,
    };

    /// Apple's effects, the delay first; the next one with a view of its own is the second unit.
    const UNITS: [&str; 8] = [
        "dely", "greq", "mrev", "dcmp", "lpas", "filt", "nbeq", "pmeq",
    ];
    /// The exit of a child whose unit has no view, or is not in a process of its own.
    const NOT_THIS_UNIT: i32 = 3;

    // What is said, and when.

    static START: OnceLock<Instant> = OnceLock::new();
    /// What callbacks said, on whichever thread, until the main thread prints it.
    static SAID: Mutex<Vec<(Duration, String)>> = Mutex::new(Vec::new());
    /// The names already printed since the last step, so that a flood is one line.
    static PRINTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

    fn now() -> Duration {
        START.get_or_init(Instant::now).elapsed()
    }

    fn log(line: impl AsRef<str>) {
        println!("[{:>6} ms] {}", now().as_millis(), line.as_ref());
    }

    fn said(what: String) {
        if let Ok(mut said) = SAID.lock() {
            said.push((now(), what));
        }
    }

    fn print_said(when: &str) {
        let taken = SAID.lock().map(|mut said| std::mem::take(&mut *said));
        let Ok(mut printed) = PRINTED.lock() else {
            return;
        };
        for (at, what) in taken.unwrap_or_default() {
            if printed.insert(what.clone()) {
                log(format!("  {when}, at {} ms: {what}", at.as_millis()));
            }
        }
    }

    fn step(name: &str) {
        print_said("before");
        if let Ok(mut printed) = PRINTED.lock() {
            printed.clear();
        }
        log(format!("== {name}"));
    }

    // The parent.

    pub(super) fn main() {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.as_slice() {
            [unit, scenario] => child(unit, scenario),
            _ => parent(),
        }
    }

    fn hosting_processes() -> Vec<(u32, String)> {
        let Ok(list) = Command::new("/bin/ps")
            .args(["-axo", "pid=,command="])
            .output()
        else {
            return Vec::new();
        };
        String::from_utf8_lossy(&list.stdout)
            .lines()
            .filter(|line| line.contains("AUHosting"))
            .filter_map(|line| {
                let (pid, command) = line.trim().split_once(' ')?;
                Some((pid.parse().ok()?, command.trim().to_owned()))
            })
            .collect()
    }

    fn parent() {
        let baseline: BTreeSet<u32> = hosting_processes().iter().map(|p| p.0).collect();
        log(format!("hosting processes before anything: {baseline:?}"));
        let run = |unit: &str, scenario: &str| -> Option<i32> {
            // A hosting process of the child before may still be leaving.
            let waited = Instant::now();
            while hosting_processes().iter().any(|p| !baseline.contains(&p.0))
                && waited.elapsed() < Duration::from_secs(60)
            {
                std::thread::sleep(Duration::from_millis(500));
            }
            println!(
                "\n######## {unit} {scenario} (waited {} ms for old hosting processes)",
                waited.elapsed().as_millis()
            );
            let exe = std::env::current_exe().expect("this program's path");
            let mut child = Command::new(exe)
                .args([unit, scenario])
                .spawn()
                .expect("a child");
            let began = Instant::now();
            loop {
                if let Some(status) = child.try_wait().expect("the child") {
                    println!("######## {unit} {scenario}: {status}");
                    return status.code();
                }
                if began.elapsed() > Duration::from_secs(150) {
                    let _ = child.kill();
                    let _ = child.wait();
                    println!("######## {unit} {scenario}: HUNG, killed after 150 s");
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let mut seen = 0;
        for unit in UNITS {
            if std::env::var_os("MEASURE_IDLE").is_some() {
                break;
            }
            if run(unit, "view") != Some(NOT_THIS_UNIT) {
                seen += 1;
            }
            if seen == 2 {
                break;
            }
        }
        for scenario in ["kill-idle", "kill-latency", "kill-value", "kill-block"] {
            run(UNITS[0], scenario);
        }
    }

    // A child: one unit, one scenario.

    fn child(unit: &str, scenario: &str) {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();
        let main = tutti_rt_main_thread::MainThreadMarker::new().expect("the main thread");
        watch_notifications();

        let subtype: [u8; 4] = unit.as_bytes().try_into().expect("four letters");
        let id = ComponentId {
            kind: component_type::EFFECT,
            subtype: FourCc::new(subtype),
            manufacturer: FourCc::new(*b"appl"),
        };
        let Some(component) = Component::find(id) else {
            log("the system has no such unit");
            std::process::exit(NOT_THIS_UNIT);
        };
        log(format!("unit: {:?}", component.name()));
        let before: BTreeSet<u32> = hosting_processes().iter().map(|p| p.0).collect();
        let host = Host::new(main).with_notify(|_| said("the host's notify".to_owned()));
        let mut instantiation = component.instantiate_in(&host, AudioUnitProcess::Separate);
        let plugin = match wait(&app, "the unit", || instantiation.try_take()) {
            Ok(plugin) => plugin,
            Err(error) => {
                log(format!("the unit was not loaded: {error}"));
                std::process::exit(NOT_THIS_UNIT);
            }
        };
        log(format!(
            "loaded in this process: {}, has a view: {}",
            plugin.is_loaded_in_process(),
            plugin.provides_user_interface()
        ));
        if plugin.is_loaded_in_process() || !plugin.provides_user_interface() {
            std::process::exit(NOT_THIS_UNIT);
        }
        let new_hosting = move || -> Vec<(u32, String)> {
            let mut all = hosting_processes();
            all.retain(|p| !before.contains(&p.0));
            all
        };
        if scenario == "kill-block" {
            for mut bus in plugin.input_buses().iter() {
                bus.set_enabled(true);
            }
            let rate = SampleRate::new(48_000.0).expect("a rate");
            let block = MaxBlock::new(Samples::new(512)).expect("a block");
            let Ok((plugin, mut processor)) = plugin.activate(rate, block) else {
                log("the unit was not activated");
                std::process::exit(1);
            };
            render(&mut processor);
            with_view(mtm, &app, plugin, Some(processor), scenario, &new_hosting);
        } else {
            with_view(mtm, &app, plugin, None, scenario, &new_hosting);
        }
        log("the child ends");
    }

    fn env_secs(name: &str, default: u64) -> Duration {
        let given = std::env::var(name).ok().and_then(|v| v.parse().ok());
        Duration::from_secs(given.unwrap_or(default))
    }

    fn render(processor: &mut Processor) {
        let input = vec![0.25; 2 * 512];
        let mut output = vec![0.0; 2 * 512];
        let began = Instant::now();
        let result = processor.process(
            Process::new(Samples::new(512), Frame::new(0))
                .audio_inputs(&[Planes::new(&input, ChannelCount::STEREO).expect("planes")])
                .audio_outputs(&mut [AudioBufferMut::from(
                    PlanesMut::new(&mut output, ChannelCount::STEREO).expect("planes"),
                )]),
        );
        log(format!(
            "a block: {result:?}, after {} ms, sounding: {}",
            began.elapsed().as_millis(),
            output.iter().any(|&sample| sample != 0.0)
        ));
    }

    fn with_view<S: State>(
        mtm: MainThreadMarker,
        app: &NSApplication,
        plugin: Plugin<S>,
        mut processor: Option<Processor>,
        scenario: &str,
        new_hosting: &dyn Fn() -> Vec<(u32, String)>,
    ) {
        step("the view is asked for");
        let mut request = plugin.request_view();
        let mut view = wait(app, "the view", || request.try_take()).expect("a view");
        let size = view.size();
        log(format!(
            "at the reply: size {size:?}, resizes: {}",
            view.can_resize()
        ));
        print_said("until the reply");

        let window = window(mtm);
        let content = window.contentView().expect("a content view");
        let initial = if size.width > 0.0 && size.height > 0.0 {
            NSSize::new(size.width, size.height)
        } else {
            NSSize::new(600.0, 400.0)
        };
        let container = Container::new(mtm, initial);
        let watch = LoopWatch::new();

        watch.during("add the view to a container in no window", || {
            view.set_parent(Handle(&container)).expect("added");
        });
        sizes("after adding", &view, &container);
        watch.during("add the container to the window", || {
            content.addSubview(&container);
        });
        sizes("in the window, not shown", &view, &container);
        watch.during("show the window", || {
            window.makeKeyAndOrderFront(None);
            app.activate();
        });
        sizes("shown", &view, &container);
        for nth in 1..=10 {
            turn(app, Duration::from_millis(200));
            sizes(
                &format!("{} ms after showing", nth * 200),
                &view,
                &container,
            );
        }
        step("the view tree and the responder chain");
        tree(&container, 0);
        chain(&container);
        log(format!(
            "hosting processes new since the load: {:?}",
            new_hosting()
        ));

        if scenario == "view" {
            for (what, grow) in [("larger", 100.0), ("smaller", -100.0), ("as before", 0.0)] {
                step(&format!("the container made {what}"));
                let target = NSSize::new(initial.width + grow, initial.height + grow * 0.8);
                watch.during("set the container's size", || {
                    container.setFrameSize(target)
                });
                turn(app, Duration::from_millis(700));
                sizes("after", &view, &container);
                tree(&container, 0);
            }
            for (what, grow) in [("larger", 100.0), ("as before", 0.0)] {
                step(&format!("the view's own size set {what}"));
                let target = ViewSize {
                    width: initial.width + grow,
                    height: initial.height + grow * 0.8,
                };
                watch.during("set the view's size", || view.set_size(target));
                turn(app, Duration::from_millis(700));
                sizes("after", &view, &container);
            }
        } else {
            let processes = new_hosting();
            let [(pid, command)] = processes.as_slice() else {
                log("NOT KILLING: not exactly one hosting process appeared with this unit");
                std::process::exit(4);
            };
            let parameters = plugin.parameters();
            let parameter = parameters.first();
            step(&format!("killing {pid}: {command}"));
            let killed = Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .status();
            log(format!("kill: {killed:?}"));
            tree(&container, 0);
            turn(app, Duration::from_millis(200));
            step("the tree 200 ms after the kill");
            tree(&container, 0);
            listen(
                app,
                &plugin,
                "with no call",
                env_secs("MEASURE_IDLE", 10),
            );
            log(format!(
                "still listed: {}",
                hosting_processes().iter().any(|p| p.0 == *pid)
            ));
            match scenario {
                "kill-latency" => {
                    step("a call: latency");
                    let began = Instant::now();
                    let latency = plugin.latency();
                    log(format!(
                        "{latency:?} after {} ms",
                        began.elapsed().as_millis()
                    ));
                    listen(app, &plugin, "after latency", env_secs("MEASURE_AFTER", 3));
                    step("a call: tail time");
                    let began = Instant::now();
                    let tail = plugin.tail_time();
                    log(format!("{tail:?} after {} ms", began.elapsed().as_millis()));
                    listen(app, &plugin, "after tail time", Duration::from_secs(3));
                }
                "kill-value" => {
                    step("a call: a parameter's value");
                    let began = Instant::now();
                    let value = parameter.as_ref().map(|p| p.value());
                    log(format!(
                        "{value:?} after {} ms",
                        began.elapsed().as_millis()
                    ));
                    listen(app, &plugin, "after the value", env_secs("MEASURE_AFTER", 5));
                }
                "kill-block" => {
                    step("a block");
                    if let Some(processor) = &mut processor {
                        render(processor);
                    }
                    listen(app, &plugin, "after the block", env_secs("MEASURE_AFTER", 5));
                }
                _ => {
                    step("the view is asked its size");
                    log(format!("{:?}", view.size()));
                    listen(app, &plugin, "after the size", env_secs("MEASURE_AFTER", 5));
                }
            }
            step("the dead view");
            tree(&container, 0);
        }

        step("removal");
        watch.during("drop the view (removeFromSuperview)", || drop(view));
        watch.during("remove the container", || container.removeFromSuperview());
        turn(app, Duration::from_secs(2));
        log("survived the removal and 2 s of the loop");
        print_said("after removal");
        step("the unit is let go of");
        drop(processor);
        drop(plugin);
        turn(app, Duration::from_secs(1));
        print_said("after the unit");
        window.orderOut(None);
    }

    /// Turns the loop, printing what comes and what tutti-au has noticed. It calls the unit not at
    /// all, unless a notice says that its parameters changed.
    fn listen<S: State>(app: &NSApplication, plugin: &Plugin<S>, when: &str, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            turn(app, Duration::from_millis(50));
            let notices = plugin.take_notices();
            if !notices.is_empty() {
                log(format!("  {when}: tutti-au notices {notices:?}"));
            }
        }
        log(format!("  {when}: done listening"));
    }

    fn turn(app: &NSApplication, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            autoreleasepool(|_| {
                let date = NSDate::dateWithTimeIntervalSinceNow(0.02);
                // SAFETY: a constant of the system's.
                let mode = unsafe { NSDefaultRunLoopMode };
                if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&date),
                    mode,
                    true,
                ) {
                    app.sendEvent(&event);
                }
            });
            print_said("while turning");
        }
    }

    fn wait<T>(app: &NSApplication, what: &str, mut take: impl FnMut() -> Option<T>) -> T {
        let began = Instant::now();
        loop {
            if let Some(value) = take() {
                log(format!(
                    "{what} came after {} ms",
                    began.elapsed().as_millis()
                ));
                return value;
            }
            assert!(
                began.elapsed() < Duration::from_secs(60),
                "{what} never came"
            );
            turn(app, Duration::from_millis(20));
        }
    }

    /// Every notification of the default center, by name and the class of its object.
    fn watch_notifications() {
        let block = RcBlock::new(|note: NonNull<NSNotification>| {
            // SAFETY: the center passes a live notification.
            let note = unsafe { note.as_ref() };
            let name = note.name().to_string();
            let object = note.object().map(|object| class_name(object.class()));
            let more = if name.contains("nvalidat") || name.contains("AudioComponent") {
                // SAFETY: a description is a string.
                let info: Option<Retained<NSString>> = note
                    .userInfo()
                    .map(|info| unsafe { msg_send![&*info, description] });
                format!(
                    ", userInfo {}",
                    info.map_or_else(String::new, |i| i.to_string())
                )
            } else {
                String::new()
            };
            said(format!("notification {name} of {object:?}{more}"));
        });
        // SAFETY: the block only takes a lock of this program's, and may be called on any thread.
        let token = unsafe {
            NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(None, None, None, &block)
        };
        std::mem::forget(token);
    }

    // Whether a call turns the loop.

    static IS_WATCHING: AtomicBool = AtomicBool::new(false);
    static TURNS: AtomicUsize = AtomicUsize::new(0);
    static MODES_SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

    extern "C" fn turned(_: CFRunLoopObserverRef, _: CFRunLoopActivity, _: *mut c_void) {
        if !IS_WATCHING.load(Ordering::Relaxed) {
            return;
        }
        TURNS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: this thread's loop; the copy is released.
        unsafe {
            let mode = CFRunLoopCopyCurrentMode(CFRunLoopGetCurrent());
            if !mode.is_null() {
                if let Ok(mut seen) = MODES_SEEN.lock() {
                    seen.insert((*mode.cast::<NSString>()).to_string());
                }
                CFRelease(mode.cast());
            }
        }
    }

    struct LoopWatch(CFRunLoopObserverRef);

    impl LoopWatch {
        fn new() -> LoopWatch {
            // SAFETY: no context; the observer is never released.
            let observer = unsafe {
                CFRunLoopObserverCreate(
                    kCFAllocatorDefault,
                    kCFRunLoopAllActivities,
                    1,
                    0,
                    turned,
                    ptr::null_mut(),
                )
            };
            assert!(!observer.is_null(), "an observer");
            LoopWatch(observer)
        }

        /// Puts the observer in every mode the loop has by now.
        fn cover_modes(&self) {
            // SAFETY: this thread's loop, a live observer, and an array that is released.
            unsafe {
                let run_loop = CFRunLoopGetCurrent();
                CFRunLoopAddObserver(run_loop, self.0, kCFRunLoopCommonModes);
                let modes = CFRunLoopCopyAllModes(run_loop);
                for i in 0..CFArrayGetCount(modes) {
                    let mode = CFArrayGetValueAtIndex(modes, i);
                    CFRunLoopAddObserver(run_loop, self.0, mode.cast());
                }
                CFRelease(modes.cast());
            }
        }

        /// Runs `call`, and says whether the loop turned inside it and what ran.
        fn during(&self, what: &str, call: impl FnOnce()) {
            print_said("before");
            if let Ok(mut printed) = PRINTED.lock() {
                printed.clear();
            }
            self.cover_modes();
            TURNS.store(0, Ordering::Relaxed);
            if let Ok(mut seen) = MODES_SEEN.lock() {
                seen.clear();
            }
            IS_WATCHING.store(true, Ordering::Relaxed);
            let began = Instant::now();
            autoreleasepool(|_| call());
            let took = began.elapsed();
            IS_WATCHING.store(false, Ordering::Relaxed);
            let seen = MODES_SEEN
                .lock()
                .map(|seen| seen.clone())
                .unwrap_or_default();
            log(format!(
                "{what}: {} us; the loop turned inside: {} observer calls, modes {seen:?}",
                took.as_micros(),
                TURNS.load(Ordering::Relaxed)
            ));
            print_said("during the call");
        }
    }

    // The views.

    define_class!(
        // SAFETY: an `NSView` that only reports what is done to it.
        #[unsafe(super(NSView))]
        #[name = "TuttiMeasureContainer"]
        struct Container;

        impl Container {
            #[unsafe(method(viewDidMoveToWindow))]
            fn moved(&self) {
                said(format!(
                    "our callback: viewDidMoveToWindow (in a window: {})",
                    self.window().is_some()
                ));
            }

            #[unsafe(method(didAddSubview:))]
            fn added(&self, _: &NSView) {
                said("our callback: didAddSubview".to_owned());
            }

            #[unsafe(method(willRemoveSubview:))]
            fn removing(&self, _: &NSView) {
                said("our callback: willRemoveSubview".to_owned());
            }
        }
    );

    impl Container {
        fn new(mtm: MainThreadMarker, size: NSSize) -> Retained<Container> {
            let frame = NSRect::new(NSPoint::ZERO, size);
            // SAFETY: `NSView`'s designated initialiser.
            unsafe { msg_send![Container::alloc(mtm), initWithFrame: frame] }
        }
    }

    struct Handle<'a>(&'a NSView);

    impl HasWindowHandle for Handle<'_> {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let handle = AppKitWindowHandle::new(NonNull::from(self.0).cast());
            // SAFETY: the view is borrowed for as long as the handle.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(handle)) })
        }
    }

    fn window(mtm: MainThreadMarker) -> Retained<NSWindow> {
        let frame = NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(1000.0, 800.0));
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable;
        // SAFETY: a plain window.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: it is kept by its `Retained`.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("au_view_measure"));
        window
    }

    fn class_name(class: &AnyClass) -> String {
        class.name().to_string_lossy().into_owned()
    }

    /// The class, and the image it comes from.
    fn with_image(class: &AnyClass) -> String {
        // SAFETY: a live class; the answer is null or a string that is never freed.
        let image = unsafe {
            let image = objc2::ffi::class_getImageName(class);
            (!image.is_null()).then(|| CStr::from_ptr(image).to_string_lossy().into_owned())
        };
        format!(
            "{} [{}]",
            class_name(class),
            image.as_deref().unwrap_or("no image")
        )
    }

    fn lineage(object: &AnyObject) -> String {
        let mut class = Some(object.class());
        let mut all = Vec::new();
        while let Some(this) = class {
            all.push(with_image(this));
            if this.name().to_bytes().starts_with(b"NS") {
                break;
            }
            class = this.superclass();
        }
        all.join(" < ")
    }

    fn tree(view: &NSView, depth: usize) {
        let frame = view.frame();
        // SAFETY: every view answers `layer`, with an object or nil.
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![view, layer] };
        log(format!(
            "{}{} frame {:?} mask {:?} layer {:?}",
            "  ".repeat(depth),
            lineage(view),
            (
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height
            ),
            view.autoresizingMask(),
            layer.map(|layer| with_image(layer.class()))
        ));
        for child in view.subviews().iter() {
            tree(&child, depth + 1);
        }
    }

    /// The responders above the unit's view, which is where its view controller is.
    fn chain(container: &NSView) {
        let subviews = container.subviews();
        let Some(unit) = subviews.iter().next() else {
            log("the container has no subview");
            return;
        };
        let mut next: Option<Retained<AnyObject>> = Some(Retained::into_super(
            Retained::into_super(Retained::into_super(unit)),
        ));
        for _ in 0..6 {
            let Some(this) = next else {
                break;
            };
            log(format!("responder: {}", lineage(&this)));
            // SAFETY: each is a responder, whose `nextResponder` is one or nil.
            next = unsafe { msg_send![&*this, nextResponder] };
        }
    }

    fn sizes(when: &str, view: &View, container: &NSView) {
        let frames: Vec<_> = container
            .subviews()
            .iter()
            .map(|child| {
                let frame = child.frame();
                (
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                )
            })
            .collect();
        let size = view.size();
        log(format!(
            "{when}: size {}x{}, the unit's view at {frames:?}",
            size.width, size.height
        ));
        print_said(when);
    }
}
