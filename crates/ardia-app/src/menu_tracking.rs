use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ardia_ui::host_data::HostTopics;

use crate::coordinator::AppCoordinator;

struct TrackingGate {
    depth: AtomicUsize,
    deferred: AtomicBool,
}

impl TrackingGate {
    const fn new() -> Self {
        Self {
            depth: AtomicUsize::new(0),
            deferred: AtomicBool::new(false),
        }
    }

    fn is_tracking(&self) -> bool {
        self.depth.load(Ordering::Acquire) > 0
    }

    fn defer_menu_sync(&self) {
        self.deferred.store(true, Ordering::Release);
    }

    fn begin(&self) {
        self.depth.fetch_add(1, Ordering::AcqRel);
    }

    fn end(&self) -> bool {
        let mut previous = self.depth.load(Ordering::Acquire);
        while previous > 0 {
            match self.depth.compare_exchange_weak(
                previous,
                previous - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return previous == 1 && self.deferred.swap(false, Ordering::AcqRel);
                }
                Err(actual) => previous = actual,
            }
        }
        self.deferred.swap(false, Ordering::AcqRel)
    }
}

static MENU_TRACKING: TrackingGate = TrackingGate::new();

pub fn is_tracking() -> bool {
    MENU_TRACKING.is_tracking()
}

pub fn defer_menu_sync() {
    MENU_TRACKING.defer_menu_sync();
}

pub fn begin_tracking() {
    MENU_TRACKING.begin();
}

pub fn end_tracking() -> bool {
    MENU_TRACKING.end()
}

pub fn install(coordinator: &Arc<AppCoordinator>) {
    let weak = Arc::downgrade(coordinator);
    observe(begin_tracking, move || {
        let needs_sync = end_tracking();
        if let Some(coordinator) = weak.upgrade() {
            coordinator.signal.emit(HostTopics::MENU_CLOSED);
            if needs_sync {
                coordinator.wake();
            }
        }
    });
}

#[cfg(target_os = "macos")]
pub fn switcher_keys_held(binding: ardia_state::shortcuts::Modifiers) -> bool {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};
    let flags = NSEvent::modifierFlags_class();
    ardia_ui::sidebar::tab_switcher::keys_held(
        binding,
        flags.contains(NSEventModifierFlags::Control),
        flags.contains(NSEventModifierFlags::Command),
        flags.contains(NSEventModifierFlags::Option),
    )
}

#[cfg(not(target_os = "macos"))]
pub fn switcher_keys_held(_binding: ardia_state::shortcuts::Modifiers) -> bool {
    true
}

#[cfg(target_os = "macos")]
fn observe(began: impl Fn() + 'static, closed: impl Fn() + 'static) {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    unsafe {
        let center: Option<Retained<AnyObject>> =
            msg_send![class!(NSNotificationCenter), defaultCenter];
        let Some(center) = center else {
            return;
        };
        let began = Arc::new(began);
        let closed = Arc::new(closed);
        let nothing: *const AnyObject = std::ptr::null();
        for (name, is_begin) in [
            ("NSMenuDidBeginTrackingNotification", true),
            ("NSMenuDidEndTrackingNotification", false),
        ] {
            let began = Arc::clone(&began);
            let closed = Arc::clone(&closed);
            let block = RcBlock::new(move |_: NonNull<AnyObject>| {
                if is_begin {
                    began();
                } else {
                    closed();
                }
            });
            let name = NSString::from_str(name);
            let observer: Option<Retained<AnyObject>> = msg_send![
                &*center,
                addObserverForName: &*name,
                object: nothing,
                queue: nothing,
                usingBlock: &*block
            ];
            std::mem::forget(observer);
            std::mem::forget(block);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn observe(_began: impl Fn() + 'static, _closed: impl Fn() + 'static) {}

#[cfg(test)]
mod tests {
    use super::TrackingGate;

    #[test]
    fn deferred_menu_sync_flushes_only_after_outermost_tracking_ends() {
        let gate = TrackingGate::new();
        assert!(!gate.is_tracking());

        gate.begin();
        assert!(gate.is_tracking());
        gate.defer_menu_sync();

        gate.begin();
        assert!(gate.is_tracking());
        assert!(!gate.end());
        assert!(gate.is_tracking());

        assert!(gate.end());
        assert!(!gate.is_tracking());
        assert!(!gate.end());
    }

    #[test]
    fn ending_without_deferred_sync_does_not_request_wake() {
        let gate = TrackingGate::new();
        gate.begin();
        assert!(!gate.end());
        assert!(!gate.is_tracking());
    }
}
