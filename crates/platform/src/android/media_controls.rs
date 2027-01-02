//! Native Android MediaSession bridge.

use std::sync::{Arc, Mutex, OnceLock};

pub use crate::common::media_controls::*;
use crate::window::Handle;

type UpdateFn = Box<dyn Fn(&MediaState) + Send + Sync>;
type ReleaseFn = Box<dyn Fn() + Send + Sync>;
type EventSink = Arc<dyn Fn(MediaEvent) + Send + Sync>;

struct Bridge {
    update: UpdateFn,
    release: ReleaseFn,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();
static SINK: Mutex<Option<EventSink>> = Mutex::new(None);
static LAST_SHOWN: Mutex<Option<MediaState>> = Mutex::new(None);

/// Registers the Android JNI MediaSession callbacks (called once by `featherspot-android`).
pub fn set_bridge(
    update: impl Fn(&MediaState) + Send + Sync + 'static,
    release: impl Fn() + Send + Sync + 'static,
) {
    let _ = BRIDGE.set(Bridge {
        update: Box::new(update),
        release: Box::new(release),
    });
}

/// Publishes a `MediaState` directly to Android's `MediaSession` from any thread
/// (including the background controller thread while the Activity/UI loop is paused).
pub fn publish_direct(np: &MediaState) {
    {
        let mut last = LAST_SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref() == Some(np) {
            return;
        }
        *last = Some(np.clone());
    }
    if let Some(bridge) = BRIDGE.get() {
        (bridge.update)(np);
    }
}

/// Clears the active Android `MediaSession` metadata when playback stops or the queue clears.
pub fn clear_direct() {
    let had = LAST_SHOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if had && let Some(bridge) = BRIDGE.get() {
        (bridge.release)();
    }
}

/// Dispatches a MediaSession callback event from Android JNI into the active listener.
pub fn dispatch_event(event: MediaEvent) {
    let sink = SINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(cb) = sink {
        cb(event);
    }
}

pub struct MediaControls {
    _private: (),
}

impl MediaControls {
    pub fn attach(
        _window: Handle,
        on_event: impl Fn(MediaEvent) + Send + 'static,
    ) -> Result<MediaControls, String> {
        let on_event = Mutex::new(on_event);
        let sink: EventSink = Arc::new(move |ev| {
            let guard = on_event.lock().unwrap_or_else(|e| e.into_inner());
            guard(ev);
        });
        *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
        Ok(MediaControls { _private: () })
    }

    pub fn update(&mut self, np: Option<MediaState>) {
        match np {
            Some(state) => publish_direct(&state),
            None => clear_direct(),
        }
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        *SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *LAST_SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(bridge) = BRIDGE.get() {
            (bridge.release)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn dispatch_event_forwards_to_attached_listener() {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        let controls = MediaControls::attach(Handle::dummy(), move |ev| {
            if matches!(ev, MediaEvent::PlayPause) {
                seen.fetch_add(1, Ordering::Relaxed);
            }
        })
        .unwrap();

        dispatch_event(MediaEvent::PlayPause);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        drop(controls);
        dispatch_event(MediaEvent::PlayPause);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }
}
