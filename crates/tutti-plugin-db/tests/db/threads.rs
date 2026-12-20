use tutti_plugin_db::{
    Change, Contents, Database, DiffEntry, Failure, FileRecord, Fingerprint, InvalidRecord,
    ParseIdError, PluginFile, PluginId, PluginInFile, SearchResult, Status, Timestamp,
};

fn send_sync<T: Send + Sync + Clone>() {}

#[test]
fn the_database_and_every_record_are_send_sync_and_clone() {
    send_sync::<Database>();
    send_sync::<Change>();
    send_sync::<FileRecord>();
    send_sync::<PluginFile>();
    send_sync::<Contents>();
    send_sync::<Status>();
    send_sync::<SearchResult>();
    send_sync::<DiffEntry>();
    send_sync::<PluginId>();
    send_sync::<ParseIdError>();
    send_sync::<InvalidRecord>();
    send_sync::<Timestamp>();
    send_sync::<Failure>();
    send_sync::<Fingerprint>();
    fn located<T: Send + Sync + Copy>() {}
    located::<PluginInFile<'static>>();
}
