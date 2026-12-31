//! The values a reply has that are what the server's answer carries.

use tutti_plugin_types::{
    Closed, ControlPage, EditorSize, Error, MenuItem, NoteName, ParamId, ParamInfo, PortConfig,
    PortConfigId, Ports, ProgramList, State,
};
use tutti_plugin_wire::Answer;
use tutti_units::Normalized;

/// A value one kind of [`Answer`] carries.
pub(crate) trait FromAnswer: Sized {
    /// The value of `answer`; `None` for an answer of another kind.
    fn from_answer(answer: Answer) -> Option<Self>;
}

impl FromAnswer for () {
    fn from_answer(answer: Answer) -> Option<()> {
        matches!(answer, Answer::Done | Answer::Replaced { .. }).then_some(())
    }
}

impl FromAnswer for Option<ParamId> {
    fn from_answer(answer: Answer) -> Option<Option<ParamId>> {
        match answer {
            Answer::CompatibleParam(param) => Some(param),
            _ => None,
        }
    }
}

impl FromAnswer for Ports {
    fn from_answer(answer: Answer) -> Option<Ports> {
        match answer {
            Answer::Ports(ports) => Some(ports),
            _ => None,
        }
    }
}

impl FromAnswer for Vec<Result<ParamInfo, Error>> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::Params(params) => Some(params),
            _ => None,
        }
    }
}

impl FromAnswer for Vec<PortConfig> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::PortConfigs(configs) => Some(configs),
            _ => None,
        }
    }
}

impl FromAnswer for Option<PortConfigId> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::CurrentPortConfig(config) => Some(config),
            _ => None,
        }
    }
}

impl FromAnswer for Vec<NoteName> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::NoteNames(names) => Some(names),
            _ => None,
        }
    }
}

impl FromAnswer for Vec<ControlPage> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::ControlPages(pages) => Some(pages),
            _ => None,
        }
    }
}

impl FromAnswer for Vec<ProgramList> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::Programs(lists) => Some(lists),
            _ => None,
        }
    }
}

impl FromAnswer for Vec<MenuItem> {
    fn from_answer(answer: Answer) -> Option<Self> {
        match answer {
            Answer::MenuItems(items) => Some(items),
            _ => None,
        }
    }
}

impl FromAnswer for State {
    fn from_answer(answer: Answer) -> Option<State> {
        match answer {
            Answer::Saved { state, .. } => Some(state),
            _ => None,
        }
    }
}

impl FromAnswer for Closed {
    fn from_answer(answer: Answer) -> Option<Closed> {
        match answer {
            Answer::Closed(closed) => Some(closed),
            _ => None,
        }
    }
}

impl FromAnswer for Normalized {
    fn from_answer(answer: Answer) -> Option<Normalized> {
        match answer {
            Answer::Value(value) => Some(value),
            _ => None,
        }
    }
}

impl FromAnswer for String {
    fn from_answer(answer: Answer) -> Option<String> {
        match answer {
            Answer::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl FromAnswer for f64 {
    fn from_answer(answer: Answer) -> Option<f64> {
        match answer {
            Answer::Plain(plain) => Some(plain),
            _ => None,
        }
    }
}

impl FromAnswer for bool {
    fn from_answer(answer: Answer) -> Option<bool> {
        match answer {
            Answer::EditorCanResize(answer) | Answer::Bypassed(answer) => Some(answer),
            _ => None,
        }
    }
}

impl FromAnswer for EditorSize {
    fn from_answer(answer: Answer) -> Option<EditorSize> {
        match answer {
            Answer::EditorSize(size) => Some(size),
            _ => None,
        }
    }
}
