//! `role` over the spec's names: CLAP's features (`plugin-features.h`) and VST3's sub-categories
//! (`ivstaudioprocessor.h`).

use tutti_plugin_scan::{Role, role};

use crate::support::{clap_id, plugin, vst3_id};

fn clap(tags: &[&str]) -> Role {
    role(&plugin(clap_id("com.example.a"), tags))
}

fn vst3(tags: &[&str]) -> Role {
    role(&plugin(vst3_id(1), tags))
}

#[test]
fn clap_features_name_the_role() {
    assert_eq!(clap(&["instrument", "synthesizer"]), Role::Instrument);
    assert_eq!(clap(&["audio-effect", "reverb"]), Role::Effect);
    assert_eq!(clap(&["note-effect"]), Role::NoteEffect);
    assert_eq!(clap(&["note-detector"]), Role::NoteEffect);
    assert_eq!(clap(&["analyzer"]), Role::Analyzer);
}

#[test]
fn clap_precedence_is_instrument_effect_note_effect_analyzer() {
    assert_eq!(clap(&["audio-effect", "instrument"]), Role::Instrument);
    assert_eq!(clap(&["analyzer", "audio-effect"]), Role::Effect);
    assert_eq!(clap(&["analyzer", "note-effect"]), Role::NoteEffect);
    assert_eq!(
        clap(&["analyzer", "note-effect", "audio-effect", "instrument"]),
        Role::Instrument
    );
}

#[test]
fn clap_features_are_compared_bytewise() {
    assert_eq!(clap(&["Instrument"]), Role::Other);
    assert_eq!(clap(&["mono", "stereo"]), Role::Other);
    assert_eq!(clap(&[]), Role::Other);
}

#[test]
fn vst3_reads_the_first_tag_only() {
    assert_eq!(vst3(&["Instrument", "Synth"]), Role::Instrument);
    assert_eq!(vst3(&["Fx", "Reverb"]), Role::Effect);
    assert_eq!(vst3(&["Analyzer"]), Role::Analyzer);
    assert_eq!(vst3(&["Fx", "Instrument"]), Role::Effect);
    assert_eq!(vst3(&["Mono", "Fx"]), Role::Other);
}

#[test]
fn vst3_panners_and_mix_converters_are_effects() {
    assert_eq!(vst3(&["Spatial", "Fx"]), Role::Effect);
    assert_eq!(vst3(&["Up-Downmix"]), Role::Effect);
}

#[test]
fn vst3_unknown_and_missing_are_other() {
    assert_eq!(vst3(&["Generator"]), Role::Other);
    assert_eq!(vst3(&["instrument"]), Role::Other);
    assert_eq!(vst3(&[]), Role::Other);
}

#[test]
fn a_clap_feature_name_means_nothing_to_a_vst3_plugin() {
    assert_eq!(vst3(&["audio-effect"]), Role::Other);
    assert_eq!(clap(&["Fx"]), Role::Other);
}
