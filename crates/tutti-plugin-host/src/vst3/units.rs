use std::collections::HashMap;

use tutti_vst3::{Inactive, Plugin, UnitId, UnitInfo};

/// The controller's unit tree: each unit's name and parent, read once.
#[derive(Debug, Default)]
pub(crate) struct Units {
    /// `None` when the controller has no `IUnitInfo`: every parameter is then in the root.
    tree: Option<HashMap<UnitId, UnitInfo>>,
}

impl Units {
    /// The units the controller lists; a unit it cannot read is left out, and a parameter in it has no group.
    pub(crate) fn read(plugin: &mut Plugin<Inactive>) -> Units {
        Units {
            tree: plugin.units().map(|view| {
                view.units()
                    .filter_map(Result::ok)
                    .map(|unit| (unit.id, unit))
                    .collect()
            }),
        }
    }

    /// The group path of a parameter in `unit`: the names of the units from the root's child down to `unit`,
    /// outermost first. The root is no group, so a parameter in it (or in none) has an empty path.
    ///
    /// # Errors
    ///
    /// What is wrong, as text for the item's reason: the unit is not in the tree, or its parents loop.
    pub(crate) fn group(&self, unit: Option<UnitId>) -> Result<Vec<String>, String> {
        let mut path = Vec::new();
        let mut at = unit.filter(|&id| id != UnitId::ROOT);
        let Some(tree) = &self.tree else {
            return match at {
                None => Ok(path),
                Some(id) => Err(format!(
                    "is in the unit {id}, and the controller lists no units"
                )),
            };
        };
        // A chain longer than the tree has a unit twice.
        for _ in 0..=tree.len() {
            let Some(id) = at else {
                path.reverse();
                return Ok(path);
            };
            let Some(info) = tree.get(&id) else {
                return Err(format!(
                    "is in the unit {id}, which the controller does not list"
                ));
            };
            path.push(info.name.clone());
            at = info.parent.filter(|&parent| parent != UnitId::ROOT);
        }
        Err("is in a unit whose parents loop".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(id: i32, parent: Option<i32>, name: &str) -> (UnitId, UnitInfo) {
        let id = UnitId::new(id).unwrap();
        let info = UnitInfo::new(id, name).with_parent(parent.map(|p| UnitId::new(p).unwrap()));
        (id, info)
    }

    fn tree(units: &[(UnitId, UnitInfo)]) -> Units {
        Units {
            tree: Some(units.iter().cloned().collect()),
        }
    }

    #[test]
    fn a_parameter_in_a_nested_unit_has_the_names_from_the_root_down() {
        let units = tree(&[
            unit(0, None, "Root"),
            unit(1, Some(0), "Voices"),
            unit(2, Some(1), "Filter"),
        ]);
        let id = |n| UnitId::new(n);
        assert_eq!(units.group(id(2)).unwrap(), ["Voices", "Filter"]);
        assert_eq!(units.group(id(1)).unwrap(), ["Voices"]);
        assert!(units.group(id(0)).unwrap().is_empty());
        assert!(units.group(None).unwrap().is_empty());
    }

    #[test]
    fn a_unit_the_tree_lacks_and_a_loop_of_parents_are_refused() {
        let units = tree(&[
            unit(0, None, "Root"),
            unit(1, Some(2), "A"),
            unit(2, Some(1), "B"),
        ]);
        assert!(units.group(UnitId::new(1)).unwrap_err().contains("loop"));
        assert!(
            units
                .group(UnitId::new(9))
                .unwrap_err()
                .contains("does not list")
        );
        let none = Units { tree: None };
        assert!(none.group(None).unwrap().is_empty());
        assert!(none.group(UnitId::new(1)).unwrap_err().contains("no units"));
    }
}
