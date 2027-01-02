use super::carries_on_tests::test_engine;
use super::*;
use crate::AudioEvent::{NoDevice, OutputChanged};
use crate::{ActiveOutput, HeadphoneCorrection, HeadphoneMode};

fn paused_headphones() -> Engine {
    let mut engine = test_engine(Arc::new(Controls::new()));
    let usb = ("usb".to_owned(), "Headphones".to_owned());
    let built_in = ("built-in".to_owned(), "Headphones".to_owned());
    *engine.controls.test_outputs.lock_or_recover() = Some(devices::TestOutputs {
        default: built_in.clone(),
        available: vec![usb, built_in],
    });
    let tuned = HeadphoneCorrection::new(HeadphoneMode::On, -3.0, 1.0, &[]).unwrap();
    engine
        .controls
        .bus
        .set_headphone_profile("usb".into(), Some(tuned));
    engine.handle(Msg::SetDevice(Some("usb".into())));
    assert_eq!(engine.controls.bus.active_headphone_correction(), tuned);
    // The default can't open. The old endpoint may still be listed.
    engine.null.as_ref().unwrap().store(false, Ordering::SeqCst);
    engine
}

fn assert_no_output(engine: &Engine, events: &Receiver<AudioEvent>) {
    assert!(engine.sink.is_none(), "kept the unusable stream");
    assert_eq!(
        engine.status.lock_or_recover().active_output,
        ActiveOutput::None
    );
    assert_eq!(
        engine.controls.bus.active_headphone_correction(),
        HeadphoneCorrection::off()
    );
    assert_eq!(events.try_recv(), Ok(OutputChanged(ActiveOutput::None)));
    assert_eq!(events.try_recv(), Ok(NoDevice));
}

#[tokio::test]
async fn choosing_default_clears_only_a_missing_output() {
    let mut engine = paused_headphones();
    let (tx, events) = std::sync::mpsc::channel();
    engine.handle(Msg::Subscribe(tx));
    let generation = engine.sink_gen;
    engine.handle(Msg::SetDevice(Some("Speakers".into())));
    assert_eq!(events.try_recv(), Ok(NoDevice));
    assert_eq!(engine.sink_gen, generation);
    let output = engine.sink.as_ref().unwrap().active_output();
    assert_eq!(output.local_key(), Some("usb"));

    // Unplug the stopped stream without a callback. A namesake isn't the same endpoint.
    let mut outputs = engine.controls.test_outputs.lock_or_recover();
    outputs.as_mut().unwrap().available.remove(0);
    drop(outputs);
    engine.handle(Msg::SetDevice(None));
    assert_no_output(&engine, &events);
}

#[tokio::test]
async fn a_failed_device_choice_gives_the_next_play_fresh_retries() {
    let mut engine = paused_headphones();
    let plug = engine.null.clone().unwrap();
    plug.store(true, Ordering::SeqCst);
    for _ in 1..MAX_QUICK_LOSSES {
        engine.handle(Msg::SimulateOutputLost);
        assert!(engine.sink.is_some());
    }
    plug.store(false, Ordering::SeqCst);
    let controls = engine.controls.clone();
    let devices = &controls.test_outputs;
    let available = std::mem::take(&mut devices.lock_or_recover().as_mut().unwrap().available);
    engine.handle(Msg::SetDevice(None));
    assert!(engine.sink.is_none());

    devices.lock_or_recover().as_mut().unwrap().available = available;
    plug.store(true, Ordering::SeqCst);
    engine.controls.paused.store(false, Ordering::SeqCst);
    engine.handle(Msg::EnsureOutput);
    assert!(engine.sink.is_some());
    engine.handle(Msg::SimulateOutputLost);
    assert!(engine.sink.is_some(), "first loss stopped the new play");
}

#[tokio::test]
async fn play_clears_a_dead_stream_when_reopening_fails() {
    let mut engine = paused_headphones();
    let (tx, events) = std::sync::mpsc::channel();
    engine.handle(Msg::Subscribe(tx));
    engine.sink.as_mut().unwrap().fail_start_for_test();
    engine.controls.paused.store(false, Ordering::SeqCst);
    engine.handle(Msg::EnsureOutput);
    assert_no_output(&engine, &events);
}
