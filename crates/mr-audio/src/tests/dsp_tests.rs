use crate::{downmix_to_mono, AudioError, Downmixer};

#[test]
fn stereo_is_averaged() {
    let out = downmix_to_mono(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2).expect("downmix");
    assert_eq!(out, vec![0.5, 0.5, 0.0]);
}

#[test]
fn mono_passes_through() {
    let input = [0.1, -0.2, 0.3];
    assert_eq!(downmix_to_mono(&input, 1).expect("downmix"), input.to_vec());
}

#[test]
fn four_channels_are_averaged() {
    let out = downmix_to_mono(&[1.0, 1.0, 0.0, 0.0], 4).expect("downmix");
    assert_eq!(out, vec![0.5]);
}

#[test]
fn zero_channels_is_an_error() {
    assert!(matches!(
        downmix_to_mono(&[1.0], 0),
        Err(AudioError::InvalidChannels(0))
    ));
    assert!(matches!(
        Downmixer::new(0),
        Err(AudioError::InvalidChannels(0))
    ));
}

#[test]
fn trailing_partial_frame_is_ignored_by_fn() {
    let out = downmix_to_mono(&[1.0, 1.0, 0.5], 2).expect("downmix");
    assert_eq!(out, vec![1.0]);
}

#[test]
fn streaming_downmixer_carries_partial_frames() {
    let mut d = Downmixer::new(2).expect("new");
    let mut out = Vec::new();
    d.process(&[1.0, 0.0, 0.2], &mut out);
    assert_eq!(out, vec![0.5]);
    d.process(&[0.4, -1.0, -1.0], &mut out);
    assert_eq!(out.len(), 3);
    assert!((out[1] - 0.3).abs() < 1e-6);
    assert_eq!(out[2], -1.0);
}

#[test]
fn empty_input_gives_empty_output() {
    assert!(downmix_to_mono(&[], 2).expect("downmix").is_empty());
}
