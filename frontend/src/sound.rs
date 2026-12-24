//! Short tones, because the operator watches the part and not the screen.

use std::cell::RefCell;
use wasm_bindgen::JsValue;
use web_sys::{AudioContext, OscillatorType};

thread_local! {
    static AUDIO: RefCell<Option<AudioContext>> = const { RefCell::new(None) };
}

/// Browsers only allow sound after a click, so this is called from one.
pub fn unlock() {
    AUDIO.with_borrow_mut(|audio| {
        if audio.is_none() {
            *audio = AudioContext::new().ok();
        }
    });
}

fn tones(audio: &AudioContext, notes: &[f32]) -> Result<(), JsValue> {
    const LENGTH: f64 = 0.13;
    for (i, &hz) in notes.iter().enumerate() {
        let from = audio.current_time() + i as f64 * LENGTH;
        let (tone, volume) = (audio.create_oscillator()?, audio.create_gain()?);
        tone.set_type(OscillatorType::Triangle);
        tone.frequency().set_value(hz);
        volume.gain().set_value_at_time(0.25, from)?;
        volume
            .gain()
            .exponential_ramp_to_value_at_time(0.001, from + LENGTH)?;
        tone.connect_with_audio_node(&volume)?;
        volume.connect_with_audio_node(&audio.destination())?;
        tone.start_with_when(from)?;
        tone.stop_with_when(from + LENGTH)?;
    }
    Ok(())
}

pub fn play(notes: &[f32]) {
    AUDIO.with_borrow(|audio| {
        if let Some(audio) = audio {
            let _ = tones(audio, notes);
        }
    });
}
