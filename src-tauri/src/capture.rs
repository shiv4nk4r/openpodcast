use crate::eq::EqChain;
use crate::models::{DeviceInfo, EqBand};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hound::{WavSpec, WavWriter};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

/// Laptop / USB mics often sit quiet. Mild boost + soft knee — less crunchy
/// than a hard ×3 into tanh.
const INPUT_GAIN: f32 = 2.35; // ~7.4 dB

fn amplify_f32(sample: f32) -> i16 {
    let x = sample * INPUT_GAIN;
    // Soft knee past ~0.85 keeps loud speech musical instead of fuzzy.
    let shaped = if x.abs() <= 0.85 {
        x
    } else {
        let sign = if x >= 0.0 { 1.0 } else { -1.0 };
        sign * (0.85 + 0.15 * ((x.abs() - 0.85) * 2.2).tanh())
    };
    (shaped * i16::MAX as f32)
        .round()
        .clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

pub struct AudioRecorder {
    stop: Arc<AtomicBool>,
    level: Arc<Mutex<f32>>,
    muted: Arc<AtomicBool>,
    path: PathBuf,
    join: Option<std::thread::JoinHandle<Result<(), String>>>,
}

pub struct EqCaptureConfig {
    pub bands: Vec<EqBand>,
    pub bypass: bool,
}

impl AudioRecorder {
    pub fn list_input_devices() -> Result<Vec<DeviceInfo>, String> {
        let host = cpal::default_host();
        let mut devices = Vec::new();
        if let Ok(iter) = host.input_devices() {
            for (i, d) in iter.enumerate() {
                let label = d.name().unwrap_or_else(|_| format!("Input {i}"));
                devices.push(DeviceInfo {
                    id: label.clone(),
                    label,
                    kind: "audioinput".into(),
                });
            }
        }
        Ok(devices)
    }

    pub fn start(
        path: PathBuf,
        device_name: Option<String>,
        eq: Option<EqCaptureConfig>,
        initially_muted: bool,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(Mutex::new(0.0f32));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let muted = Arc::new(AtomicBool::new(initially_muted));
        let mute_cb = muted.clone();
        let stop_c = stop.clone();
        let level_c = level.clone();
        let path_c = path.clone();
        let eq_cfg = eq.unwrap_or(EqCaptureConfig {
            bands: Vec::new(),
            bypass: true,
        });

        let join = std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let host = cpal::default_host();
                let device = if let Some(name) = device_name {
                    host.input_devices()
                        .map_err(|e| e.to_string())?
                        .find(|d| d.name().ok().as_ref() == Some(&name))
                        .ok_or_else(|| format!("Audio device not found: {name}"))?
                } else {
                    host.default_input_device()
                        .ok_or_else(|| "No default input device".to_string())?
                };

                let config = device
                    .default_input_config()
                    .map_err(|e| e.to_string())?;
                let sample_rate = config.sample_rate().0;
                let channels = config.channels();
                let sample_format = config.sample_format();

                let spec = WavSpec {
                    channels,
                    sample_rate,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                };
                let writer = WavWriter::create(&path_c, spec).map_err(|e| e.to_string())?;
                let writer = Arc::new(Mutex::new(Some(writer)));
                let writer_cb = writer.clone();
                let write_error = Arc::new(Mutex::new(None));
                let error_cb = write_error.clone();
                let stop_cb = stop_c.clone();
                let level_cb = level_c.clone();

                let eq_chain = Arc::new(Mutex::new(EqChain::new(
                    &eq_cfg.bands,
                    eq_cfg.bypass,
                    sample_rate as f32,
                    channels as usize,
                )));

                let stream = match sample_format {
                    cpal::SampleFormat::F32 => {
                        let eq_cb = eq_chain.clone();
                        device
                            .build_input_stream(
                                &config.into(),
                                move |data: &[f32], _| {
                                    if stop_cb.load(Ordering::Relaxed) {
                                        return;
                                    }
                                    // Keep the WAV clock running even while muted.
                                    let muted = mute_cb.load(Ordering::Relaxed);
                                    let mut peak = 0.0f32;
                                    let mut eq = eq_cb.lock();
                                    if let Some(w) = writer_cb.lock().as_mut() {
                                        let ch = channels as usize;
                                        for (i, &s) in data.iter().enumerate() {
                                            let processed = eq.process_sample_f32(
                                                if muted { 0.0 } else { s }, i % ch.max(1),
                                            );
                                            let out = if muted { 0 } else { amplify_f32(processed) };
                                            peak = peak.max((out as f32).abs() / i16::MAX as f32);
                                            if let Err(e) = w.write_sample(out) {
                                                *error_cb.lock() = Some(e.to_string());
                                                stop_cb.store(true, Ordering::Relaxed);
                                                break;
                                            }
                                        }
                                    }
                                    *level_cb.lock() = peak;
                                },
                                {
                                    let error = write_error.clone();
                                    move |e| *error.lock() = Some(format!("Audio stream error: {e}"))
                                },
                                None,
                            )
                            .map_err(|e| e.to_string())?
                    }
                    cpal::SampleFormat::I16 => {
                        let eq_cb = eq_chain.clone();
                        device
                            .build_input_stream(
                                &config.into(),
                                move |data: &[i16], _| {
                                    if stop_cb.load(Ordering::Relaxed) {
                                        return;
                                    }
                                    // Keep the WAV clock running even while muted.
                                    let muted = mute_cb.load(Ordering::Relaxed);
                                    let mut peak = 0.0f32;
                                    let mut eq = eq_cb.lock();
                                    if let Some(w) = writer_cb.lock().as_mut() {
                                        let ch = channels as usize;
                                        for (i, &s) in data.iter().enumerate() {
                                            let f = if muted { 0.0 } else { s as f32 / i16::MAX as f32 };
                                            let processed =
                                                eq.process_sample_f32(f, i % ch.max(1));
                                            let out = if muted { 0 } else { amplify_f32(processed) };
                                            peak = peak
                                                .max((out as f32).abs() / i16::MAX as f32);
                                            if let Err(e) = w.write_sample(out) {
                                                *error_cb.lock() = Some(e.to_string());
                                                stop_cb.store(true, Ordering::Relaxed);
                                                break;
                                            }
                                        }
                                    }
                                    *level_cb.lock() = peak;
                                },
                                {
                                    let error = write_error.clone();
                                    move |e| *error.lock() = Some(format!("Audio stream error: {e}"))
                                },
                                None,
                            )
                            .map_err(|e| e.to_string())?
                    }
                    other => return Err(format!("Unsupported sample format: {other:?}")),
                };

                stream.play().map_err(|e| e.to_string())?;
                let _ = ready_tx.send(Ok(()));

                while !stop_c.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                drop(stream);
                if let Some(w) = writer.lock().take() {
                    w.finalize().map_err(|e| e.to_string())?;
                }
                if let Some(e) = write_error.lock().take() {
                    return Err(e);
                }
                Ok(())
            })();

            if let Err(e) = &result {
                let _ = ready_tx.send(Err(e.clone()));
            }
            result
        });

        ready_rx
            .recv()
            .map_err(|_| "Audio thread ended early".to_string())??;

        Ok(Self {
            stop,
            muted,
            level,
            path,
            join: Some(join),
        })
    }

    pub fn level(&self) -> f32 {
        *self.level.lock()
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn stop(mut self) -> Result<PathBuf, String> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            j.join().map_err(|_| "Audio recorder thread failed".to_string())??;
        }
        Ok(self.path.clone())
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        // Also signal the worker if the studio is torn down without an explicit stop.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Sample a bounded window in each bucket, even for multi-hour recordings.
pub fn waveform(path: &std::path::Path) -> Result<serde_json::Value, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let frames = reader.duration() as u64;
    if frames == 0 || spec.sample_rate == 0 { return Err("Empty WAV".into()); }
    let buckets = 900u64.min(frames);
    let mut peaks = Vec::with_capacity(buckets as usize);
    for i in 0..buckets {
        let start = i * frames / buckets;
        let count = ((i + 1) * frames / buckets - start).min(2048);
        reader.seek(start as u32).map_err(|e| e.to_string())?;
        let mut peak = 0.0f32;
        for sample in reader.samples::<i16>().take(count as usize * spec.channels as usize) {
            let value = sample.map_err(|e| e.to_string())? as f32;
            peak = peak.max(value.abs() / 32768.0);
        }
        peaks.push(peak);
    }
    Ok(serde_json::json!({
        "peaks": peaks,
        "duration": frames as f64 / spec.sample_rate as f64,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_preserves_stereo_peaks_and_duration() {
        let path = std::env::temp_dir().join(format!("{}.wav", uuid::Uuid::new_v4()));
        let spec = WavSpec {
            channels: 2, sample_rate: 48000, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = WavWriter::create(&path, spec).unwrap();
        for _ in 0..4800 {
            writer.write_sample(0i16).unwrap();
            writer.write_sample(-16384i16).unwrap();
        }
        writer.finalize().unwrap();
        let result = waveform(&path).unwrap();
        let peaks = result["peaks"].as_array().unwrap();
        assert_eq!(peaks.len(), 900);
        assert!(peaks.iter().all(|p| p.as_f64() == Some(0.5)));
        assert_eq!(result["duration"].as_f64(), Some(0.1));
        std::fs::remove_file(path).unwrap();
    }
}
