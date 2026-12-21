use tutti_vst3_sys::Steinberg::Vst::{
    IAudioProcessor, IComponent, IComponentTrait, IEditController,
};
use tutti_vst3_sys::Steinberg::{
    FUnknown, IPluginFactory2, IPluginFactory2Trait, IPluginFactory3, IPluginFactory3Trait,
    IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo, kInvalidArgument,
    kNoInterface, kResultFalse, kResultOk,
};
use tutti_vst3_sys::{ComPtr, Interface};

use super::host::{COMPONENT_CID, CONTROLLER_CID, Pair, create, factory, text, wide};

fn bytes(cid: &[std::ffi::c_char; 16]) -> [u8; 16] {
    cid.map(|c| c as u8)
}

#[test]
fn the_factory_lists_the_effect_class_and_its_controller_class() {
    let factory = factory();
    // SAFETY: the factory is live; zeroed infos are valid to fill.
    unsafe {
        assert_eq!(factory.countClasses(), 2);
        let mut info: PClassInfo = std::mem::zeroed();
        assert_eq!(factory.getClassInfo(0, &mut info), kResultOk);
        assert_eq!(bytes(&info.cid), COMPONENT_CID);
        assert_eq!(text(&info.category), "Audio Module Class");
        assert_eq!(text(&info.name), "Tutti Shared");
        assert_eq!(info.cardinality, 0x7FFF_FFFF);
        assert_eq!(factory.getClassInfo(1, &mut info), kResultOk);
        assert_eq!(bytes(&info.cid), CONTROLLER_CID);
        assert_eq!(text(&info.category), "Component Controller Class");
        assert_eq!(factory.getClassInfo(2, &mut info), kInvalidArgument);
        assert_eq!(factory.getClassInfo(-1, &mut info), kInvalidArgument);
        let mut vendor: PFactoryInfo = std::mem::zeroed();
        assert_eq!(factory.getFactoryInfo(&mut vendor), kResultOk);
        assert_eq!(text(&vendor.vendor), "tutti");
    }
}

#[test]
fn the_extended_class_infos_carry_the_sub_categories_and_a_unicode_name() {
    let factory = factory();
    let two: ComPtr<IPluginFactory2> = factory.cast().expect("factory 2");
    let three: ComPtr<IPluginFactory3> = factory.cast().expect("factory 3");
    // SAFETY: the factories are live; zeroed infos are valid to fill.
    unsafe {
        let mut info: PClassInfo2 = std::mem::zeroed();
        assert_eq!(two.getClassInfo2(0, &mut info), kResultOk);
        assert_eq!(bytes(&info.cid), COMPONENT_CID);
        assert_eq!(text(&info.subCategories), "Fx");
        assert_eq!(text(&info.vendor), "tutti");
        assert_eq!(two.getClassInfo2(1, &mut info), kResultOk);
        assert_eq!(text(&info.category), "Component Controller Class");
        assert_eq!(two.getClassInfo2(2, &mut info), kInvalidArgument);
        let mut info: PClassInfoW = std::mem::zeroed();
        assert_eq!(three.getClassInfoUnicode(0, &mut info), kResultOk);
        assert_eq!(wide(&info.name), "Tutti Shared");
        assert_eq!(bytes(&info.cid), COMPONENT_CID);
        assert_eq!(three.getClassInfoUnicode(2, &mut info), kInvalidArgument);
    }
}

#[test]
fn an_unknown_class_or_interface_creates_nothing() {
    let (result, obj) = create::<IComponent>(b"tutti-shared-nop");
    assert_eq!((result, obj.is_none()), (kResultFalse, true));
    // The controller class does not answer `IComponent`, nor the effect class `IEditController`.
    let (result, obj) = create::<IComponent>(&CONTROLLER_CID);
    assert_eq!((result, obj.is_none()), (kNoInterface, true));
    let (result, obj) = create::<IEditController>(&COMPONENT_CID);
    assert_eq!((result, obj.is_none()), (kNoInterface, true));
    let factory = factory();
    // SAFETY: the factory is live; a null slot is refused.
    let refused = unsafe {
        factory.createInstance(
            COMPONENT_CID.as_ptr().cast(),
            <FUnknown as Interface>::IID.as_ptr().cast(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(refused, kInvalidArgument);
}

#[test]
fn the_controller_is_a_separate_object_the_component_names_by_class_id() {
    let pair = Pair::new();
    let mut cid: [std::ffi::c_char; 16] = [0; 16];
    // SAFETY: the component is live and the id is writable.
    let result = unsafe { pair.component.getControllerClassId(&mut cid) };
    assert_eq!(result, kResultOk);
    assert_eq!(bytes(&cid), CONTROLLER_CID);
    assert!(pair.component.cast::<IEditController>().is_none());
    assert!(pair.controller.cast::<IComponent>().is_none());
    assert!(pair.controller.cast::<IAudioProcessor>().is_none());
    assert_ne!(
        pair.component.as_ptr().cast::<u8>(),
        pair.controller.as_ptr().cast::<u8>()
    );
    // Each creation is a new object.
    let again = create::<IComponent>(&COMPONENT_CID)
        .1
        .expect("a second effect");
    assert_ne!(again.as_ptr(), pair.component.as_ptr());
}
