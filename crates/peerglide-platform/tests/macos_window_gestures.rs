#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use peerglide_platform::macos_trackpad::{Phase, WindowGestures};

    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let _app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    for _ in 0..2 {
        let mut gestures = WindowGestures::start().expect("register local NSEvent monitor");
        assert_eq!(gestures.poll(None), [Phase::Waiting; 2]);
        drop(gestures);
    }
    println!("PASS local window gesture monitor registration and teardown");
}
