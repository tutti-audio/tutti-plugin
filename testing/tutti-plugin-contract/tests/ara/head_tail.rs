//! A playback region's head and tail time, the same case in both hostings.

use libloading::Library;
use tutti_plugin_contract::{Format, PluginFiles};
use tutti_plugin_host::tutti_ara::{
    AudioModificationId, ErrorKind, HostServices, PlaybackRegionId, PlaybackRegionProperties,
    RegionSequenceId, Roles, TimeRange, TransformationFlags,
};
use tutti_units::Seconds;

use crate::doors::set_head_tail;
use crate::hosting::{Hosting, trials};
use crate::support::{NoAudio, REGION, document_with, shell};

trials!(in_process, server,);

const RENDERER: Roles = Roles::PLAYBACK_RENDERER;

fn properties(seconds: f64) -> PlaybackRegionProperties<'static> {
    PlaybackRegionProperties::new(
        RegionSequenceId::new(1),
        TimeRange::new(Seconds::new(0.0), Seconds::new(seconds)),
        TimeRange::new(Seconds::new(0.0), Seconds::new(seconds)),
    )
}

/// `tell` sets what the plugin answers from then on.
fn head_and_tail_times_follow_the_plugin(
    hosting: &Hosting,
    plugin_files: &PluginFiles,
    tell: &dyn Fn(f64, f64),
) {
    let mut plugin = shell(hosting, plugin_files, Format::Clap);
    tell(0.25, 0.5);
    let services = HostServices::builder(NoAudio).with_model_updates();
    let (_init, mut document) = document_with(&plugin, services.build());
    let times = document.head_tail_times(REGION).expect("a region");
    assert_eq!(
        times.get(),
        Some((0.25, 0.5)),
        "after the cycle that made it"
    );

    tell(1.0, 2.0);
    let mut edit = document.edit();
    edit.update_playback_region(REGION, &properties(2.0));
    edit.finish();
    assert_eq!(times.get(), Some((1.0, 2.0)), "after an edit");

    // The plugin will say at the next `notifyModelUpdates` that the region changed: a cycle that is dropped makes
    // none.
    let mut edit = document.edit();
    edit.restore(&crate::server::script("notify region 1 0 0 0 0\n"));
    drop(edit);
    tell(3.0, 4.0);
    document.notify_model_updates();
    document.is_licensed(&[], TransformationFlags::empty(), false);
    assert_eq!(times.get(), Some((3.0, 4.0)), "after the plugin's change");

    tell(-1.0, 0.0);
    let mut edit = document.edit();
    edit.update_playback_region(REGION, &properties(3.0));
    edit.finish();
    assert_eq!(times.get(), None, "an answer the header does not allow");
    assert!(document.counts().bad_head_tail_times > 0);

    // A region whose create fails: the cycle is dropped, as its errors are expected.
    let unmade = PlaybackRegionId::new(2);
    let mut edit = document.edit();
    edit.create_playback_region(unmade, AudioModificationId::new(9), &properties(1.0));
    drop(edit);
    document.is_licensed(&[], TransformationFlags::empty(), false);
    assert_eq!(
        document.head_tail_times(unmade).err(),
        Some(ErrorKind::NotFound)
    );

    tell(5.0, 6.0);
    let mut edit = document.edit();
    edit.destroy_playback_region(REGION);
    assert_eq!(times.get(), None, "from the call that destroys the region");
    edit.finish();
    assert_eq!(times.get(), None);
    assert_eq!(
        document.head_tail_times(REGION).err(),
        Some(ErrorKind::NotFound)
    );

    let mut edit = document.edit();
    edit.create_playback_region(REGION, AudioModificationId::new(1), &properties(1.0));
    edit.finish();
    let again = document.head_tail_times(REGION).expect("a region");
    assert_eq!(again.get(), Some((5.0, 6.0)));
    assert_eq!(times.get(), None, "the handle of the region that is gone");

    // A bound plugin has the controller alive, and so the times.
    let bound = plugin
        .bind_ara(&document, RENDERER, RENDERER)
        .expect("bound");
    drop(document);
    assert_eq!(again.get(), Some((5.0, 6.0)), "a plugin is bound to it");
    drop(bound);
    plugin.close();
    assert_eq!(again.get(), None, "the controller is gone");
}

fn in_process() {
    let plugin_files = PluginFiles::ara_shell();
    // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
    let library =
        unsafe { Library::new(plugin_files.file(Format::Clap)) }.expect("the library opens");
    let tell = |head, tail| set_head_tail(&library, head, tail);
    head_and_tail_times_follow_the_plugin(&Hosting::InProcess, &plugin_files, &tell);
}

fn server() {
    let plugin_files = PluginFiles::ara_shell();
    let (server, dir) = crate::server::logging_server();
    let hosting = Hosting::Server(server);
    let library = plugin_files.file(Format::Clap);
    let tell = |head, tail| {
        let Hosting::Server(server) = &hosting else {
            unreachable!("made above");
        };
        crate::server::set_head_tail(server, dir.path(), library, head, tail);
    };
    head_and_tail_times_follow_the_plugin(&hosting, &plugin_files, &tell);
}
