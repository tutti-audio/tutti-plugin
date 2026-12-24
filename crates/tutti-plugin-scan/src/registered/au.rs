use tutti_au::{Component, ComponentId, component_type};
use tutti_plugin_db::{AuId, PluginRecord};

/// The installed units that process audio or notes. An output unit is a door to the sound hardware and not a plugin.
pub(super) fn plugins() -> Vec<PluginRecord> {
    Component::all()
        .filter(|unit| unit.id().kind != component_type::OUTPUT)
        .map(|unit| {
            let version = unit.version().map(|version| version.to_string());
            record(unit.id(), &unit.name().unwrap_or_default(), version)
        })
        .collect()
}

/// `name` is by convention `Manufacturer: Name`. One without a manufacturer is the name whole.
fn record(id: ComponentId, name: &str, version: Option<String>) -> PluginRecord {
    let (vendor, name) = match name.split_once(':') {
        Some((vendor, name)) if !vendor.trim().is_empty() && !name.trim().is_empty() => {
            (Some(vendor.trim().to_owned()), name.trim())
        }
        _ => (None, name.trim()),
    };
    PluginRecord {
        id: AuId {
            kind: id.kind.to_bytes(),
            subtype: id.subtype.to_bytes(),
            manufacturer: id.manufacturer.to_bytes(),
        }
        .into(),
        name: name.to_owned(),
        vendor,
        version,
        url: None,
        description: None,
        tags: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use tutti_au::FourCc;

    use super::*;

    #[test]
    fn a_name_gives_the_manufacturer_before_its_colon() {
        let id = ComponentId {
            kind: FourCc::new(*b"aufx"),
            subtype: FourCc::new(*b"dely"),
            manufacturer: FourCc::new(*b"appl"),
        };
        for (full, vendor, name) in [
            ("Apple: AUDelay", Some("Apple"), "AUDelay"),
            ("A: B: C", Some("A"), "B: C"),
            ("AUDelay", None, "AUDelay"),
            (": AUDelay", None, ": AUDelay"),
            ("Apple:", None, "Apple:"),
            ("", None, ""),
        ] {
            let record = record(id, full, None);
            assert_eq!((record.vendor.as_deref(), &*record.name), (vendor, name));
            assert_eq!(record.id.to_string(), "au:aufx/dely/appl");
        }
    }
}
