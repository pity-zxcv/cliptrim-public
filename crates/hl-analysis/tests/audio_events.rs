use hl_analysis::{
    AnalysisEvent, AudioLabelDocument, analyze_pcm, evaluate_audio_events,
    summarize_audio_evaluations,
};
use hl_render::audio::PcmAudio;

#[test]
fn audio_label_fixtures_parse_and_cover_five_recordings() {
    let files = [
        "sample-14.audio-labels.json",
        "sample-13.audio-labels.json",
        "sample-12.audio-labels.json",
        "sample-11.audio-labels.json",
        "sample-15.audio-labels.json",
    ];
    let mut total = 0usize;
    for file in files {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(file),
        )
        .unwrap();
        let labels: AudioLabelDocument = serde_json::from_str(&text).unwrap();
        assert!(!labels.evaluation_windows.is_empty());
        assert!(labels.events.iter().any(|event| event.kind == "hit"));
        assert!(
            labels
                .events
                .iter()
                .any(|event| event.kind == "killConfirm")
        );
        total += labels.events.len();
    }
    assert!(total >= 70);
}

#[test]
fn sustained_high_frequency_tone_pair_becomes_onset_candidate() {
    let sample_rate = 48_000u32;
    let duration = 1.2f64;
    let frames = (duration * sample_rate as f64) as usize;
    let mut samples = vec![0i16; frames * 2];
    let start = (0.50 * sample_rate as f64) as usize;
    let end = (0.68 * sample_rate as f64) as usize;
    for frame in start..end {
        let t = frame as f32 / sample_rate as f32;
        let envelope = ((frame - start) as f32 / 480.0).min(1.0);
        let value = 0.055
            * envelope
            * ((2.0 * std::f32::consts::PI * 8_350.0 * t).sin()
                + (2.0 * std::f32::consts::PI * 11_700.0 * t).sin())
            * 0.5;
        let pcm = (value * 32767.0) as i16;
        samples[frame * 2] = pcm;
        samples[frame * 2 + 1] = pcm;
    }
    let analysis = analyze_pcm(&PcmAudio {
        samples,
        sample_rate,
        channels: 2,
    });
    assert!(
        analysis
            .onsets
            .iter()
            .any(|onset| { (onset.time - 0.50).abs() <= 0.06 && onset.tone_pair_score >= 24.0 }),
        "expected a tonal-pair onset near 0.50 s: {:?}",
        analysis
            .onsets
            .iter()
            .filter(|onset| onset.time > 0.4 && onset.time < 0.75)
            .map(|onset| (onset.time, onset.tone_pair_score, onset.strength))
            .collect::<Vec<_>>()
    );
}

#[test]
fn audio_evaluation_restricts_predictions_to_label_windows() {
    let labels = AudioLabelDocument {
        schema_version: 1,
        media_file: "x.wav".into(),
        media_root: "D:/obs".into(),
        label_method: String::new(),
        evaluation_windows: vec![hl_analysis::AudioEvaluationWindow {
            start: 10.0,
            end: 11.0,
            reason: "test".into(),
        }],
        events: vec![hl_analysis::AudioLabel {
            time: 10.5,
            kind: "hit".into(),
            certainty: "high".into(),
            audibility: None,
            hit_type: None,
            note: String::new(),
        }],
    };
    let event = |time: f64, kind: &str, confidence: f64| AnalysisEvent {
        time,
        kind: kind.into(),
        confidence,
        evidence_frame_path: None,
        details: serde_json::Map::new(),
    };
    let predictions = vec![
        event(10.52, "hitCandidate", 0.8),
        event(12.0, "hitCandidate", 0.8),
        event(10.54, "killConfirmSoundCandidate", 0.8),
    ];
    let evaluation = evaluate_audio_events(&labels, &predictions, 0.05);
    assert_eq!(evaluation.hit.true_positives, 1);
    assert_eq!(evaluation.hit.false_positives, 0);
    assert_eq!(evaluation.kill_confirm.false_positives, 1);
    let aggregate = summarize_audio_evaluations(&[evaluation]);
    assert_eq!(aggregate.hit.precision, 1.0);
}
