//! `IXmlRepresentationController`: the pages of [`PAGES`], as the SDK's `XmlRepresentationHelper` writes them.

use std::ffi::CStr;
use std::fmt::Write;

use tutti_vst3_sys::Steinberg::Vst::RepresentationInfo;

use crate::core::pages::PAGES;
use crate::core::trigger;

/// The XML for the remote `info`, or `None` for one the plugin does not know.
pub(super) fn xml(info: &RepresentationInfo, told: u8) -> Option<String> {
    // SAFETY: the bytes of an array of C characters.
    let name = unsafe { std::slice::from_raw_parts(info.name.as_ptr().cast(), info.name.len()) };
    let name = CStr::from_bytes_until_nul(name).ok()?.to_str().ok()?;
    let known = if told == trigger::QUICK_CONTROLS {
        "Quick Controls 8 Cells"
    } else {
        "Generic 8 Cells"
    };
    if name != known || told == trigger::NO_CONTROL_PAGES {
        return None;
    }
    if told == trigger::CONTROL_PAGES_UNREADABLE {
        return Some("<vstXML>".to_owned());
    }
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE vstXML PUBLIC \"-//Steinberg//DTD VST Remote 1.1//EN\" \
         \"http://dtd.steinberg.net/VST-Remote-1.1.dtd\">\n\
         <vstXML version=\"1.0\">\n<representation name=\"{name}\" vendor=\"\" version=\"\">\n"
    );
    if told == trigger::CONTROL_PAGE_TEMPLATES {
        xml.push_str("<page name=\"Main\" template=\"main\"/>\n");
    } else {
        for page in &PAGES {
            let _ = writeln!(xml, "<page name=\"{}\">", page.name);
            for knob in page.knobs {
                let _ = match knob {
                    // A lamp beside the knob is not what the knob changes.
                    Some(id) => writeln!(
                        xml,
                        "<cell>\n<layer type=\"LED\" parameterID=\"2\"/>\n\
                         <layer type=\"knob\" parameterID=\"{id}\"/>\n</cell>"
                    ),
                    None => writeln!(xml, "<cell/>"),
                };
            }
            xml.push_str("</page>\n");
        }
    }
    xml.push_str("</representation>\n</vstXML>\n");
    Some(xml)
}
