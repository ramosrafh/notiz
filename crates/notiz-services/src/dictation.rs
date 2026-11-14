//! Voice dictation: record the microphone, encode a WAV, and POST it to a
//! local OpenAI-compatible transcription server (Whisper via Lemonade). The
//! returned text is meant to prefill the chat composer, saving typing.
//!
//! The recorder is intentionally minimal: one default input device, captured
//! into a shared buffer while a [`Recording`] is alive. Stopping it mixes the
//! channels to mono, resamples to 16 kHz (what Whisper expects), and returns a
//! 16-bit PCM WAV in memory. No files touch disk.

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::agents::Dictation;

/// Target sample rate for Whisper-style models.
const TARGET_RATE: u32 = 16_000;

/// An in-progress microphone capture. Drop or call [`Recording::stop`] to end
/// it; the cpal stream stops when this is dropped.
pub struct Recording {
    stream: cpal::Stream,
    shared: Arc<Mutex<Captured>>,
    source_rate: u32,
    channels: u16,
}

#[derive(Default)]
struct Captured {
    samples: Vec<f32>,
}

// cpal streams are not `Send` on all platforms; the recording lives on the UI
// thread via a blocking task, so this is fine for our usage.
unsafe impl Send for Recording {}

impl Recording {
    /// Opens the default input device and starts capturing. Returns an error
    /// when there is no input device or the stream can't be built.
    pub fn start() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| "No microphone input device found".to_owned())?;
        let config = device
            .default_input_config()
            .map_err(|error| format!("No default input config: {error}"))?;
        let source_rate = config.sample_rate().0;
        let channels = config.channels();
        let shared = Arc::new(Mutex::new(Captured::default()));
        let sink = shared.clone();

        let err_fn = |error| tracing_error(&format!("input stream error: {error}"));
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &config.into(),
                move |data: &[f32], _: &_| push_samples(&sink, data.iter().copied()),
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &config.into(),
                move |data: &[i16], _: &_| {
                    push_samples(&sink, data.iter().map(|&s| s as f32 / i16::MAX as f32))
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                &config.into(),
                move |data: &[u16], _: &_| {
                    push_samples(
                        &sink,
                        data.iter()
                            .map(|&s| (s as f32 - u16::MAX as f32 / 2.0) / (u16::MAX as f32 / 2.0)),
                    )
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported sample format: {other:?}")),
        }
        .map_err(|error| format!("Could not open microphone: {error}"))?;

        stream
            .play()
            .map_err(|error| format!("Could not start microphone: {error}"))?;

        Ok(Self {
            stream,
            shared,
            source_rate,
            channels,
        })
    }

    /// Stops the capture and returns a 16 kHz mono 16-bit WAV in memory. Returns
    /// an error when nothing was captured.
    pub fn stop(self) -> Result<Vec<u8>, String> {
        drop(self.stream);
        let captured = self
            .shared
            .lock()
            .map_err(|_| "Recording buffer was poisoned".to_owned())?;
        let mono = to_mono(&captured.samples, self.channels);
        if mono.is_empty() {
            return Err("No audio captured".to_owned());
        }
        let resampled = resample_linear(&mono, self.source_rate, TARGET_RATE);
        encode_wav(&resampled, TARGET_RATE)
    }
}

fn push_samples<I: IntoIterator<Item = f32>>(sink: &Arc<Mutex<Captured>>, samples: I) {
    if let Ok(mut guard) = sink.lock() {
        guard.samples.extend(samples);
    }
}

/// Averages interleaved channels down to mono.
fn to_mono(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let channels = channels.max(1) as usize;
    if channels == 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}

/// Simple linear resampler. Good enough for speech; avoids a heavy dependency.
fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let out_len = ((input.len() as f64) * ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src = i as f64 / ratio;
        let left = src.floor() as usize;
        let frac = (src - left as f64) as f32;
        let a = input.get(left).copied().unwrap_or(0.0);
        let b = input.get(left + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// Writes 16-bit PCM mono WAV bytes.
fn encode_wav(samples: &[f32], rate: u32) -> Result<Vec<u8>, String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec)
            .map_err(|error| format!("WAV init failed: {error}"))?;
        for &sample in samples {
            let clamped = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            writer
                .write_sample(clamped)
                .map_err(|error| format!("WAV write failed: {error}"))?;
        }
        writer
            .finalize()
            .map_err(|error| format!("WAV finalize failed: {error}"))?;
    }
    Ok(cursor.into_inner())
}

fn tracing_error(message: &str) {
    eprintln!("dictation: {message}");
}

/// Sends WAV audio to the configured transcription endpoint and returns the
/// recognized text. Issues a one-off model `load` first when configured (cheap
/// and idempotent on Lemonade).
pub async fn transcribe(config: Dictation, wav: Vec<u8>) -> Result<String, String> {
    let client = reqwest::Client::new();
    let base = config.base_url.trim_end_matches('/');

    if config.load_model {
        // Best-effort: a failure here is reported, since nothing will transcribe
        // without a loaded model.
        let body = serde_json::json!({ "model_name": config.model });
        let response = client
            .post(format!("{base}/load"))
            .json(&body)
            .send()
            .await
            .map_err(|error| format!("Could not reach transcription server: {error}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(format!("Model load failed ({status}): {}", text.trim()));
        }
    }

    let part = reqwest::multipart::Part::bytes(wav)
        .file_name("dictation.wav")
        .mime_str("audio/wav")
        .map_err(|error| format!("Invalid audio part: {error}"))?;
    let form = reqwest::multipart::Form::new()
        .text("model", config.model.clone())
        .part("file", part);

    let response = client
        .post(format!("{base}/audio/transcriptions"))
        .multipart(form)
        .send()
        .await
        .map_err(|error| format!("Could not reach transcription server: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("Transcription failed ({status}): {}", text.trim()));
    }

    let body = response
        .text()
        .await
        .map_err(|error| format!("Could not read transcription: {error}"))?;
    Ok(parse_transcription(&body))
}

/// Extracts the transcript text from the server's response, accepting both the
/// OpenAI `{ "text": "…" }` shape and a plain-text body.
fn parse_transcription(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(text) = value.get("text").and_then(|t| t.as_str())
    {
        return text.trim().to_owned();
    }
    body.trim().trim_matches('"').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_downmix_averages_channels() {
        let stereo = [0.0, 1.0, 0.5, 0.5];
        assert_eq!(to_mono(&stereo, 2), vec![0.5, 0.5]);
    }

    #[test]
    fn resample_is_identity_for_equal_rates() {
        let input = vec![0.1, 0.2, 0.3];
        assert_eq!(resample_linear(&input, 16_000, 16_000), input);
    }

    #[test]
    fn resample_changes_length_proportionally() {
        let input = vec![0.0; 100];
        let out = resample_linear(&input, 32_000, 16_000);
        assert_eq!(out.len(), 50);
    }

    #[test]
    fn parses_openai_json_and_plain_text() {
        assert_eq!(parse_transcription("{\"text\": \" hello \"}"), "hello");
        assert_eq!(parse_transcription("  hi there  "), "hi there");
        assert_eq!(parse_transcription("\"quoted\""), "quoted");
    }

    #[test]
    fn wav_encodes_a_readable_header() {
        let wav = encode_wav(&[0.0, 0.5, -0.5], TARGET_RATE).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
    }
}
