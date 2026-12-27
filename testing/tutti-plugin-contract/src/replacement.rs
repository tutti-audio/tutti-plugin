//! `Plugin::compatible_param`: which parameter takes over from one of another plugin (`IRemapParamID`).

use tutti_plugin_db::{ClassUid, PluginId};
use tutti_plugin_types::{ErrorKind, ParamId};

use crate::Format;
use crate::cases::{Case, CaseContext, close, load, load_single_component};
use crate::hosting::Plugin;
use crate::spec;

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Vst3 => vec![
            ("a_replaced_plugins_parameter_has_its_new_id", mapped),
            ("a_plugin_that_maps_no_parameter_says_so", |context| {
                not_said(load_single_component(context));
            }),
        ],
        Format::Clap | Format::Au => vec![("a_plugin_that_maps_no_parameter_says_so", |context| {
            not_said(load(context));
        })],
    }
}

fn mapped(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let (old, param, new) = spec::REPLACED;
    let old = PluginId::Vst3(ClassUid::from(old));
    let (param, new) = (ParamId::new(param), ParamId::new(new));
    let mut ask = |replaced: &PluginId, param| plugin.compatible_param(replaced, param);
    assert_eq!(ask(&old, param).expect("an answer"), Some(new));
    assert_eq!(ask(&old, new).expect("an answer"), None);
    let itself = PluginId::Vst3(ClassUid::from(spec::SINGLE_COMPONENT));
    assert_eq!(ask(&itself, param).expect("an answer"), None);
    let clap = "clap:com.example.old".parse().expect("an id");
    let error = ask(&clap, param).expect_err("no VST 3 plugin");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    close(plugin);
}

fn not_said(mut plugin: Plugin) {
    let old = PluginId::Vst3(ClassUid::from(spec::REPLACED.0));
    let error = plugin
        .compatible_param(&old, ParamId::new(0))
        .expect_err("the plugin does not say");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    close(plugin);
}
