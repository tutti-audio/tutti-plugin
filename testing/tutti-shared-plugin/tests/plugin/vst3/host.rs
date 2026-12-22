//! A bare VST 3 host: the factory, the two objects of the class pair, and the streams and lists it passes in.

use std::ffi::{c_char, c_void};
use std::sync::Mutex;

use tutti_shared_plugin::GetPluginFactory;
use tutti_shared_plugin::transcript::{self, Saved};
use tutti_vst3_sys::Steinberg::Vst::{
    IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentTrait, IConnectionPoint,
    IConnectionPointTrait, IEditController, IEditControllerTrait, IParamValueQueue,
    IParamValueQueueTrait, IParameterChanges, IParameterChangesTrait, IUnitInfo, ProcessData,
    ProcessSetup,
};
use tutti_vst3_sys::Steinberg::{
    IBStream, IBStreamTrait, IPluginBaseTrait, IPluginFactory, IPluginFactoryTrait,
    kInvalidArgument, kNotImplemented, kResultOk, tresult,
};
use tutti_vst3_sys::{Class, ComPtr, ComWrapper, Interface};

/// The effect class id and the controller class id, as sixteen bytes in memory order.
pub(crate) const COMPONENT_CID: [u8; 16] = *b"tutti-shared-cmp";
pub(crate) const CONTROLLER_CID: [u8; 16] = *b"tutti-shared-ctl";

/// The module's factory.
pub(crate) fn factory() -> ComPtr<IPluginFactory> {
    // SAFETY: the export hands the caller one reference to a live factory.
    unsafe { ComPtr::from_raw(GetPluginFactory()) }.expect("the module has a factory")
}

/// `createInstance` for a class id and an interface: the tresult and the object, if any.
pub(crate) fn create<I: Interface>(cid: &[u8; 16]) -> (tresult, Option<ComPtr<I>>) {
    let factory = factory();
    let mut obj: *mut c_void = std::ptr::null_mut();
    // SAFETY: the factory is live; both ids are sixteen bytes and the slot is writable.
    let result =
        unsafe { factory.createInstance(cid.as_ptr().cast(), I::IID.as_ptr().cast(), &mut obj) };
    // SAFETY: a created object arrives with one reference for the caller.
    (result, unsafe { ComPtr::from_raw(obj.cast::<I>()) })
}

/// The component and its controller, created from the factory as a host does.
pub(crate) struct Pair {
    pub(crate) component: ComPtr<IComponent>,
    pub(crate) processor: ComPtr<IAudioProcessor>,
    pub(crate) controller: ComPtr<IEditController>,
    pub(crate) units: ComPtr<IUnitInfo>,
}

impl Pair {
    /// Creates both objects; neither is initialized.
    pub(crate) fn new() -> Pair {
        let component = create::<IComponent>(&COMPONENT_CID)
            .1
            .expect("the effect class");
        let controller = create::<IEditController>(&CONTROLLER_CID)
            .1
            .expect("the controller class");
        Pair {
            processor: component.cast().expect("the component is a processor"),
            units: controller.cast().expect("the controller has units"),
            component,
            controller,
        }
    }

    /// Initializes both and connects them, as a host does before a state moves between them.
    pub(crate) fn start() -> Pair {
        let pair = Pair::new();
        // SAFETY: both objects are live; a host passes a context or null.
        unsafe {
            assert_eq!(pair.component.initialize(std::ptr::null_mut()), kResultOk);
            assert_eq!(pair.controller.initialize(std::ptr::null_mut()), kResultOk);
        }
        let (a, b): (ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>) = (
            pair.component.cast().expect("a connection point"),
            pair.controller.cast().expect("a connection point"),
        );
        // SAFETY: both are live.
        unsafe {
            assert_eq!(a.connect(b.as_ptr()), kResultOk);
            assert_eq!(b.connect(a.as_ptr()), kResultOk);
        }
        pair
    }

    /// The component's `getState` bytes.
    pub(crate) fn component_bytes(&self) -> Vec<u8> {
        let stream = MemStream::new(&[]);
        // SAFETY: the component and the stream are live.
        assert_eq!(unsafe { self.component.getState(stream.ptr()) }, kResultOk);
        stream.bytes()
    }

    /// The controller's `getState` bytes.
    pub(crate) fn controller_bytes(&self) -> Vec<u8> {
        let stream = MemStream::new(&[]);
        // SAFETY: the controller and the stream are live.
        assert_eq!(unsafe { self.controller.getState(stream.ptr()) }, kResultOk);
        stream.bytes()
    }

    pub(crate) fn component_saved(&self) -> Saved {
        transcript::parse(&self.component_bytes()).expect("a state the reader parses")
    }

    pub(crate) fn controller_saved(&self) -> Saved {
        transcript::parse(&self.controller_bytes()).expect("a state the reader parses")
    }

    /// `IComponent::setState` over a stream of these bytes.
    pub(crate) fn set_component_state(&self, bytes: &[u8]) -> tresult {
        // SAFETY: the component and the stream are live.
        unsafe { self.component.setState(MemStream::new(bytes).ptr()) }
    }

    /// `IEditController::setComponentState` over a stream of these bytes.
    pub(crate) fn set_state_on_controller_from_component(&self, bytes: &[u8]) -> tresult {
        // SAFETY: the controller and the stream are live.
        unsafe {
            self.controller
                .setComponentState(MemStream::new(bytes).ptr())
        }
    }

    /// `IEditController::setState` over a stream of these bytes.
    pub(crate) fn set_controller_state(&self, bytes: &[u8]) -> tresult {
        // SAFETY: the controller and the stream are live.
        unsafe { self.controller.setState(MemStream::new(bytes).ptr()) }
    }

    /// `setupProcessing` with a 32-bit realtime setup.
    pub(crate) fn setup(&self, rate: f64, max: i32) -> tresult {
        let mut setup = ProcessSetup {
            processMode: 0,
            symbolicSampleSize: 0,
            maxSamplesPerBlock: max,
            sampleRate: rate,
        };
        // SAFETY: the processor is live and `setup` is writable.
        unsafe { self.processor.setupProcessing(&mut setup) }
    }

    /// One block of 32 frames with these queues as its parameter changes.
    pub(crate) fn process(&self, queues: &[(u32, &[(i32, f64)])]) -> tresult {
        let changes = Changes::new(queues);
        // SAFETY: a zeroed `ProcessData` is integers and null pointers, valid to fill.
        let mut data: ProcessData = unsafe { std::mem::zeroed() };
        data.numSamples = 32;
        data.inputParameterChanges = changes.ptr();
        // SAFETY: the processor is live; the data and its list outlive the call.
        unsafe { self.processor.process(&mut data) }
    }
}

/// A memory `IBStream` the host owns. A read hands out at most 7 bytes, as a host's stream may.
pub(crate) struct MemStream {
    wrapper: ComWrapper<Mem>,
}

struct Mem(Mutex<(Vec<u8>, usize)>);

impl Class for Mem {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for Mem {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: i32, read: *mut i32) -> tresult {
        let mut guard = self.0.lock().unwrap();
        let (bytes, at) = &mut *guard;
        let n = bytes
            .len()
            .saturating_sub(*at)
            .min(num_bytes as usize)
            .min(7);
        // SAFETY: `buffer` is `num_bytes >= n` writable bytes and `bytes[at..at + n]` is in range.
        unsafe { std::ptr::copy_nonoverlapping(bytes[*at..].as_ptr(), buffer.cast(), n) };
        *at += n;
        // SAFETY: the plugin passes a writable count or null.
        if let Some(read) = unsafe { read.as_mut() } {
            *read = n as i32;
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, num_bytes: i32, written: *mut i32) -> tresult {
        let mut guard = self.0.lock().unwrap();
        let (bytes, at) = &mut *guard;
        // SAFETY: `buffer` is `num_bytes` readable bytes.
        let data = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), num_bytes as usize) };
        bytes.truncate(*at);
        bytes.extend_from_slice(data);
        *at += data.len();
        // SAFETY: the plugin passes a writable count or null.
        if let Some(written) = unsafe { written.as_mut() } {
            *written = num_bytes;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: i64, _mode: i32, result: *mut i64) -> tresult {
        self.0.lock().unwrap().1 = pos as usize;
        // SAFETY: the plugin passes a writable position or null.
        if let Some(result) = unsafe { result.as_mut() } {
            *result = pos;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut i64) -> tresult {
        // SAFETY: the plugin passes a writable position or null.
        if let Some(pos) = unsafe { pos.as_mut() } {
            *pos = self.0.lock().unwrap().1 as i64;
        }
        kResultOk
    }
}

impl MemStream {
    /// A stream to read these bytes from the start, or to write into when empty.
    pub(crate) fn new(bytes: &[u8]) -> MemStream {
        MemStream {
            wrapper: ComWrapper::new(Mem(Mutex::new((bytes.to_vec(), 0)))),
        }
    }

    pub(crate) fn ptr(&self) -> *mut IBStream {
        self.wrapper
            .as_com_ref::<IBStream>()
            .expect("a stream")
            .as_ptr()
    }

    /// Everything written into the stream.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        self.wrapper.0.lock().unwrap().0.clone()
    }
}

/// An `IParameterChanges` over `(id, [(offset, value)])` queues.
struct Changes {
    wrapper: ComWrapper<ChangeList>,
}

struct ChangeList(Vec<ComWrapper<Queue>>);

struct Queue {
    id: u32,
    points: Vec<(i32, f64)>,
}

impl Class for ChangeList {
    type Interfaces = (IParameterChanges,);
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

impl IParameterChangesTrait for ChangeList {
    unsafe fn getParameterCount(&self) -> i32 {
        self.0.len() as i32
    }

    unsafe fn getParameterData(&self, index: i32) -> *mut IParamValueQueue {
        self.0
            .get(index as usize)
            .map_or(std::ptr::null_mut(), |q| {
                q.as_com_ref::<IParamValueQueue>()
                    .expect("a queue")
                    .as_ptr()
            })
    }

    unsafe fn addParameterData(&self, _id: *const u32, _index: *mut i32) -> *mut IParamValueQueue {
        std::ptr::null_mut()
    }
}

impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> u32 {
        self.id
    }

    unsafe fn getPointCount(&self) -> i32 {
        self.points.len() as i32
    }

    unsafe fn getPoint(&self, index: i32, offset: *mut i32, value: *mut f64) -> tresult {
        let Some(&(at, v)) = self.points.get(index as usize) else {
            return kInvalidArgument;
        };
        // SAFETY: the plugin passes writable slots.
        unsafe {
            *offset = at;
            *value = v;
        }
        kResultOk
    }

    unsafe fn addPoint(&self, _offset: i32, _value: f64, _index: *mut i32) -> tresult {
        kNotImplemented
    }
}

impl Changes {
    fn new(queues: &[(u32, &[(i32, f64)])]) -> Changes {
        let queues = queues
            .iter()
            .map(|&(id, points)| {
                ComWrapper::new(Queue {
                    id,
                    points: points.to_vec(),
                })
            })
            .collect();
        Changes {
            wrapper: ComWrapper::new(ChangeList(queues)),
        }
    }

    fn ptr(&self) -> *mut IParameterChanges {
        self.wrapper
            .as_com_ref::<IParameterChanges>()
            .expect("a list")
            .as_ptr()
    }
}

/// A C name array as text.
pub(crate) fn text(chars: &[c_char]) -> String {
    // SAFETY: the plugin NUL-terminates what it fills.
    unsafe { std::ffi::CStr::from_ptr(chars.as_ptr()) }
        .to_str()
        .expect("utf-8")
        .to_owned()
}

/// A UTF-16 name array as text.
pub(crate) fn wide(units: &[u16]) -> String {
    let len = units.iter().position(|&u| u == 0).expect("NUL-terminated");
    String::from_utf16(&units[..len]).expect("utf-16")
}
