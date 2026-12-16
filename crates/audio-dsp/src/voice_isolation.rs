//! Local voice isolation provider for the shared playback and export audio chains.

use std::sync::OnceLock;

use crate::{AudioEffect, ParamSpec, Unit};

/// A host can register a provider with locally loaded weights at startup.
/// The returned processor takes a smoothed `amount` in percent, where zero is dry.
/// It must obey the normal real-time AudioEffect contract, including latency reporting.
pub trait LocalVoiceIsolation: Send + Sync {
    fn create(&self, sample_rate: f32, channels: usize) -> Option<Box<dyn AudioEffect>>;
}

static PROVIDER: OnceLock<Box<dyn LocalVoiceIsolation>> = OnceLock::new();

pub fn register_local_provider(provider: Box<dyn LocalVoiceIsolation>) -> bool {
    PROVIDER.set(provider).is_ok()
}

pub fn available() -> bool {
    PROVIDER.get().is_some()
}

pub(crate) struct Bypass {
    amount: f32,
}

impl Bypass {
    pub(crate) const PARAMS: &'static [ParamSpec] = &[ParamSpec::new("amount", "Amount", 0.0, 100.0, 0.0, Unit::Percent)];
}

pub(crate) fn create(rate: f32, channels: usize) -> Box<dyn AudioEffect> {
    with_provider(PROVIDER.get().map(|provider| provider.as_ref()), rate, channels)
}

fn with_provider(provider: Option<&dyn LocalVoiceIsolation>, rate: f32, channels: usize) -> Box<dyn AudioEffect> {
    provider.and_then(|p| p.create(rate, channels)).unwrap_or_else(|| Box::new(Bypass { amount: 0.0 }))
}

impl AudioEffect for Bypass {
    fn id(&self) -> &'static str {
        "voice_isolation"
    }
    fn params(&self) -> &'static [ParamSpec] {
        Self::PARAMS
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "amount" {
            return false;
        }
        self.amount = Self::PARAMS[0].sanitize(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "amount").then_some(self.amount)
    }
    fn reset(&mut self) {}
    fn process(&mut self, _: &mut [&mut [f32]]) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_provider_passes_audio_through() {
        struct MissingWeights;
        impl LocalVoiceIsolation for MissingWeights {
            fn create(&self, rate: f32, channels: usize) -> Option<Box<dyn AudioEffect>> {
                assert_eq!((rate, channels), (48_000.0, 2));
                None
            }
        }
        let mut fx = with_provider(Some(&MissingWeights), 48_000.0, 2);
        assert!(fx.set_param("amount", 100.0));
        let (mut l, mut r) = ([0.1, -0.25], [0.5, 0.125]);
        fx.process(&mut [&mut l, &mut r]);
        assert_eq!((l, r), ([0.1, -0.25], [0.5, 0.125]));
        assert_eq!(fx.latency(), 0);
    }
}
