//! A plugin's pages for a hardware controller (`remote-controls.h`, `ivstrepresentation.h`,
//! `parametersForOverviewWithCount`): what `control_pages` gives, and CLAP's notices about them.

use tutti_plugin_types::{ControlPage, ControlPageId, ErrorKind, Notice};

use crate::cases::{
    Case, CaseContext, close, deactivate, load, trigger_controller, trigger_plugin,
};
use crate::process::{layout, setup};
use crate::spec::trigger;
use crate::{Format, spec};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("the_plugin_gives_its_control_pages", given),
        ("a_plugin_without_control_pages_has_none", none),
    ];
    if format != Format::Au {
        list.push(("control_pages_that_cannot_be_read_are_an_error", unreadable));
    }
    if format == Format::Clap {
        list.push(("changed_and_suggested_control_pages_are_noticed", noticed));
        list.push((
            "a_notice_of_control_pages_stays_through_an_activation",
            stays,
        ));
    }
    if format == Format::Vst3 {
        list.push(("control_pages_for_quick_controls_are_given", quick_controls));
        list.push(("control_pages_from_templates_are_unsupported", templates));
    }
    list
}

/// The page without the unused knobs at its end, which only CLAP's pages have.
fn trimmed(mut page: ControlPage) -> ControlPage {
    while page.params.last() == Some(&None) {
        page.params.pop();
    }
    page
}

fn assert_pages(context: &CaseContext<'_>, pages: Vec<ControlPage>) {
    if context.format == Format::Clap {
        assert!(pages.iter().all(|page| page.params.len() == 8), "{pages:?}");
    }
    let pages: Vec<_> = pages.into_iter().map(trimmed).collect();
    assert_eq!(pages, spec::control_pages(context.format));
}

fn given(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    assert_pages(context, plugin.control_pages().expect("pages"));
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_pages(context, controller.control_pages().expect("pages"));
    close(deactivate(controller, processor));
}

fn none(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_CONTROL_PAGES);
    assert_eq!(plugin.control_pages().expect("an answer"), []);
    close(plugin);
}

fn error_with(context: &CaseContext<'_>, told: u8) -> ErrorKind {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, told);
    let error = plugin.control_pages().expect_err("an error");
    close(plugin);
    error.kind()
}

fn unreadable(context: &CaseContext<'_>) {
    let kind = error_with(context, trigger::CONTROL_PAGES_UNREADABLE);
    assert_eq!(kind, ErrorKind::Malformed);
}

fn templates(context: &CaseContext<'_>) {
    let kind = error_with(context, trigger::CONTROL_PAGE_TEMPLATES);
    assert_eq!(kind, ErrorKind::Unsupported);
}

fn quick_controls(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::QUICK_CONTROLS);
    assert_pages(context, plugin.control_pages().expect("pages"));
    close(plugin);
}

/// The plugin suggests page 7 and then page 9.
fn about_pages(notices: Vec<Notice>) -> Vec<Notice> {
    notices
        .into_iter()
        .filter(|notice| {
            matches!(
                notice,
                Notice::ControlPagesChanged | Notice::ControlPageSuggested(_)
            )
        })
        .collect()
}

fn noticed(context: &CaseContext<'_>) {
    let (mut controller, processor) = load(context)
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    controller.take_notices();
    trigger_controller(&mut controller, 0, trigger::CONTROL_PAGES, None);
    assert_eq!(
        about_pages(controller.take_notices()),
        [
            Notice::ControlPagesChanged,
            Notice::ControlPageSuggested(ControlPageId::new(9))
        ]
    );
    assert_eq!(about_pages(controller.take_notices()), []);
    close(deactivate(controller, processor));
}

/// An activation reads no pages, so what was said of them before is still to hear.
fn stays(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::CONTROL_PAGES);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(about_pages(controller.take_notices()).len(), 2);
    close(deactivate(controller, processor));
}
