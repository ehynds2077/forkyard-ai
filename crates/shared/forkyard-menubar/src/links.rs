//! Links people open that belong to Forkyard, as macOS delivers them: as Apple
//! events, to the app whose Info.plist claims the `forkyard` scheme.
use std::sync::Mutex;

/// Links macOS has handed over and the app has not handled yet.
static WAITING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The links opened since this was last called.
pub fn take() -> Vec<String> {
    WAITING
        .lock()
        .map(|mut links| std::mem::take(&mut *links))
        .unwrap_or_default()
}

/// Start receiving links. Call it before starting the backend or the session
/// host: macOS gives the link that launched Forkyard to the first of its processes
/// to register as an app, and the session host does so for its menu-bar item.
#[cfg(not(target_os = "macos"))]
pub fn listen() {}

/// Start receiving links. Call it before starting the backend or the session
/// host: macOS gives the link that launched Forkyard to the first of its processes
/// to register as an app, and the session host does so for its menu-bar item.
#[cfg(target_os = "macos")]
pub fn listen() {
    use objc2::{
        MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::AnyObject,
        sel,
    };
    use objc2_foundation::{
        NSAppleEventDescriptor, NSAppleEventManager, NSObject, NSObjectProtocol,
    };

    /// Both the class and the ID of the event that asks an app to open a URL.
    const GET_URL: u32 = u32::from_be_bytes(*b"GURL");
    /// The event parameter that holds the URL.
    const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

    define_class!(
        // SAFETY: NSObject has no extra subclass requirements. AppKit delivers
        // Apple events on the main thread.
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        struct LinkHandler;
        unsafe impl NSObjectProtocol for LinkHandler {}
        impl LinkHandler {
            #[unsafe(method(openLink:withReply:))]
            fn open_link(&self, event: &NSAppleEventDescriptor, _reply: &AnyObject) {
                // SAFETY: the method takes a four-character code and returns an
                // autoreleased descriptor, or nil without that parameter.
                let url: Option<Retained<NSAppleEventDescriptor>> =
                    unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT_OBJECT] };
                if let (Some(link), Ok(mut waiting)) =
                    (url.and_then(|url| url.stringValue()), WAITING.lock())
                {
                    waiting.push(link.to_string());
                }
            }
        }
    );

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    // This registers the process as the app.
    objc2_app_kit::NSApplication::sharedApplication(main_thread);
    // SAFETY: init is NSObject's initializer, and the class has no ivars.
    let handler: Retained<LinkHandler> =
        unsafe { msg_send![LinkHandler::alloc(main_thread), init] };
    // SAFETY: the selector names the method above, whose arguments are the ones
    // an event handler gets.
    let () = unsafe {
        msg_send![
            &NSAppleEventManager::sharedAppleEventManager(),
            setEventHandler: &*handler,
            andSelector: sel!(openLink:withReply:),
            forEventClass: GET_URL,
            andEventID: GET_URL,
        ]
    };
    // The manager does not retain its handler, which is needed until the app quits.
    std::mem::forget(handler);
}
