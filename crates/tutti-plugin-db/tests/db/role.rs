//! `PluginRecord::role` over the spec's names: CLAP's features (`plugin-features.h`) and VST3's sub-categories
//! (`ivstaudioprocessor.h`).

use tutti_plugin_db::{PluginId, PluginRecord, PluginRole};

use crate::support::{clap_id, vst3_id};

fn plugin(id: PluginId, tags: &[&str]) -> PluginRecord {
    PluginRecord {
        name: "a plugin".to_owned(),
        id,
        vendor: None,
        version: None,
        url: None,
        description: None,
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        replaces: Vec::new(),
    }
}

fn clap(tags: &[&str]) -> PluginRole {
    plugin(clap_id("com.example.a"), tags).role()
}

fn vst3(tags: &[&str]) -> PluginRole {
    plugin(vst3_id(1), tags).role()
}

#[test]
fn clap_features_name_the_role() {
    assert_eq!(clap(&["instrument", "synthesizer"]), PluginRole::Instrument);
    assert_eq!(clap(&["audio-effect", "reverb"]), PluginRole::Effect);
    assert_eq!(clap(&["note-effect"]), PluginRole::NoteEffect);
    assert_eq!(clap(&["note-detector"]), PluginRole::NoteEffect);
    assert_eq!(clap(&["analyzer"]), PluginRole::Analyzer);
}

#[test]
fn clap_precedence_is_instrument_effect_note_effect_analyzer() {
    assert_eq!(
        clap(&["audio-effect", "instrument"]),
        PluginRole::Instrument
    );
    assert_eq!(clap(&["analyzer", "audio-effect"]), PluginRole::Effect);
    assert_eq!(clap(&["analyzer", "note-effect"]), PluginRole::NoteEffect);
    assert_eq!(
        clap(&["analyzer", "note-effect", "audio-effect", "instrument"]),
        PluginRole::Instrument
    );
}

#[test]
fn clap_features_are_compared_bytewise() {
    assert_eq!(clap(&["Instrument"]), PluginRole::Other);
    assert_eq!(clap(&["mono", "stereo"]), PluginRole::Other);
    assert_eq!(clap(&[]), PluginRole::Other);
}

#[test]
fn vst3_reads_the_first_tag_only() {
    assert_eq!(vst3(&["Instrument", "Synth"]), PluginRole::Instrument);
    assert_eq!(vst3(&["Fx", "Reverb"]), PluginRole::Effect);
    assert_eq!(vst3(&["Analyzer"]), PluginRole::Analyzer);
    assert_eq!(vst3(&["Fx", "Instrument"]), PluginRole::Effect);
    assert_eq!(vst3(&["Mono", "Fx"]), PluginRole::Other);
}

#[test]
fn vst3_panners_and_mix_converters_are_effects() {
    assert_eq!(vst3(&["Spatial", "Fx"]), PluginRole::Effect);
    assert_eq!(vst3(&["Up-Downmix"]), PluginRole::Effect);
}

#[test]
fn vst3_unknown_and_missing_are_other() {
    assert_eq!(vst3(&["Generator"]), PluginRole::Other);
    assert_eq!(vst3(&["instrument"]), PluginRole::Other);
    assert_eq!(vst3(&[]), PluginRole::Other);
}

#[test]
fn a_clap_feature_name_means_nothing_to_a_vst3_plugin() {
    assert_eq!(vst3(&["audio-effect"]), PluginRole::Other);
    assert_eq!(clap(&["Fx"]), PluginRole::Other);
}

#[test]
fn an_audio_units_type_is_its_role() {
    for (id, role) in [
        ("au:aumu/abcd/efgh", PluginRole::Instrument),
        ("au:aufx/abcd/efgh", PluginRole::Effect),
        ("au:aumf/abcd/efgh", PluginRole::Effect),
        ("au:auol/abcd/efgh", PluginRole::Effect),
        ("au:aumi/abcd/efgh", PluginRole::NoteEffect),
        ("au:auou/abcd/efgh", PluginRole::Other),
    ] {
        // Its tags are not read.
        assert_eq!(
            plugin(id.parse().unwrap(), &["analyzer"]).role(),
            role,
            "{id}"
        );
    }
}
