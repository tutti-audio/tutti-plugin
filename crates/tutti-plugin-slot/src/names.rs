//! What the plugin calls its parameters.

use std::collections::HashMap;

use tutti_plugin_types::{Error, ParamId, ParamInfo};

/// The names, in the plugin's own order.
#[derive(Debug, Default)]
pub(crate) struct Names {
    ids: Vec<ParamId>,
    by_id: HashMap<ParamId, String>,
    /// The first parameter of each name.
    by_name: HashMap<String, ParamId>,
}

impl Names {
    pub(crate) fn new(names: impl IntoIterator<Item = (ParamId, String)>) -> Names {
        let mut made = Names::default();
        for (id, name) in names {
            made.add(id, name);
        }
        made
    }

    /// Those of what a plugin lists. A parameter it cannot describe has none.
    pub(crate) fn of(params: Vec<Result<ParamInfo, Error>>) -> Names {
        Names::new(
            params
                .into_iter()
                .filter_map(Result::ok)
                .map(|info| (info.id(), info.name().to_owned())),
        )
    }

    /// Adds a parameter after those there are, unless it is among them.
    pub(crate) fn add(&mut self, id: ParamId, name: String) {
        if self.by_id.contains_key(&id) {
            return;
        }
        self.ids.push(id);
        self.by_name.entry(name.clone()).or_insert(id);
        self.by_id.insert(id, name);
    }

    pub(crate) fn name(&self, id: ParamId) -> Option<&str> {
        self.by_id.get(&id).map(String::as_str)
    }

    pub(crate) fn named(&self, name: &str) -> Option<ParamId> {
        self.by_name.get(name).copied()
    }

    /// Puts `values` in the plugin's order, and those it does not list after them.
    pub(crate) fn sort<V>(&self, values: &mut [(ParamId, V)]) {
        let at: HashMap<ParamId, usize> = self.ids.iter().copied().zip(0..).collect();
        values.sort_by_key(|(id, _)| at.get(id).copied().unwrap_or(usize::MAX));
    }
}
