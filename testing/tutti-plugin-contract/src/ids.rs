//! The test plugin's parameter numbers, as each format's host calls them. The cases speak numbers; an Audio Unit's host
//! knows a parameter by the hash of its key path, so the wrappers of the `hosting` module translate in both directions.
//! An id the host gives that is no such hash stays as it is, so that it equals no number and fails its case.

use tutti_plugin_types::{ControlPage, Error, Notice, ParamId, Report, State};

use crate::Format;

/// The key path of each parameter of the Audio Unit, at its number.
const KEY_PATHS: [&str; 6] = [
    "gain",
    "mode",
    "meter",
    "hidden",
    "script",
    "voices.filter.tone",
];

/// How the parameters of one plugin are called.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ids {
    hashed: bool,
    /// A state load whose values notice, which an Audio Unit has for each, no case is told of.
    pub(crate) load_hidden: bool,
}

impl Ids {
    pub(crate) fn of(format: Format) -> Ids {
        Ids {
            hashed: format == Format::Au,
            load_hidden: false,
        }
    }

    /// Whether the plugin is an Audio Unit, whose ids are hashes.
    pub(crate) fn is_au(self) -> bool {
        self.hashed
    }

    /// The id the host knows parameter `number` by.
    pub(crate) fn host_id(self, number: ParamId) -> ParamId {
        let path = KEY_PATHS.get(number.get() as usize);
        match path {
            Some(path) if self.hashed => ParamId::from_name(path),
            _ => number,
        }
    }

    /// The number of the parameter the host calls `id`.
    pub(crate) fn number_of(self, id: ParamId) -> ParamId {
        if !self.hashed {
            return id;
        }
        let number = KEY_PATHS
            .iter()
            .position(|path| ParamId::from_name(path) == id);
        number.map_or(id, |number| ParamId::new(number as u32))
    }

    /// `state` with its pending values called as the host calls them.
    pub(crate) fn state_to_host(self, state: &State) -> State {
        let mut state = state.clone();
        for (id, _) in &mut state.pending {
            *id = self.host_id(*id);
        }
        state
    }

    /// `state`, of the host, with its pending values called by their numbers.
    pub(crate) fn numbered_state(self, state: Result<State, Error>) -> Result<State, Error> {
        state.map(|mut state| {
            state.pending = self.values(std::mem::take(&mut state.pending));
            state
        })
    }

    pub(crate) fn values<T>(self, list: Vec<(ParamId, T)>) -> Vec<(ParamId, T)> {
        list.into_iter()
            .map(|(id, value)| (self.number_of(id), value))
            .collect()
    }

    /// `pages` with the parameters called by their numbers.
    pub(crate) fn pages(
        self,
        pages: Result<Vec<ControlPage>, Error>,
    ) -> Result<Vec<ControlPage>, Error> {
        pages.map(|mut pages| {
            for id in pages.iter_mut().flat_map(|page| page.params.iter_mut()) {
                *id = id.map(|id| self.number_of(id));
            }
            pages
        })
    }

    pub(crate) fn errors(
        self,
        list: Result<Vec<(ParamId, Error)>, Error>,
    ) -> Result<Vec<(ParamId, Error)>, Error> {
        list.map(|list| self.values(list))
    }

    /// `report` with the parameters called by their numbers.
    pub(crate) fn report(self, mut report: Report) -> Report {
        match &mut report {
            Report::Notice(Notice::Edit { id, .. }) => *id = self.number_of(*id),
            Report::ValuesRead {
                values: Ok(values), ..
            } => *values = self.values(std::mem::take(values)),
            _ => {}
        }
        report
    }

    /// `notices` with the parameters called by their numbers, less a [hidden](Self::load_hidden) load's.
    pub(crate) fn notices(&mut self, mut notices: Vec<Notice>) -> Vec<Notice> {
        if std::mem::take(&mut self.load_hidden) {
            let mut told = false;
            notices.retain_mut(|notice| {
                let Notice::ParamsChanged { values, info } = notice else {
                    return true;
                };
                told = std::mem::take(values);
                *info
            });
            assert!(told, "a state load is told as a values change");
        }
        for notice in &mut notices {
            if let Notice::Edit { id, .. } = notice {
                *id = self.number_of(*id);
            }
        }
        notices
    }
}
