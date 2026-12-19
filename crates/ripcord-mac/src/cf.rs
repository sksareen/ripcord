//! Small, safe wrappers over the Core Foundation and accessibility calls the crate needs.

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize};
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::ptr::NonNull;

pub(crate) type Ax = CFRetained<AXUIElement>;

pub(crate) fn name(s: &'static str) -> CFRetained<CFString> {
    CFString::from_static_str(s)
}

/// One attribute of one element. `None` covers "no such attribute", "no value" and every error.
pub(crate) fn attr(el: &AXUIElement, attribute: &CFString) -> Option<CFRetained<CFType>> {
    let mut out: *const CFType = std::ptr::null();
    // SAFETY: `out` is a valid place for one pointer. On success the call stores a +1 reference.
    let err = unsafe { el.copy_attribute_value(attribute, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    // SAFETY: the copy rule gives us ownership of the returned object.
    NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// Several attributes in one round trip to the app. The result has one entry per requested
/// attribute; `None` where the app had nothing to give. `Err` when the element is gone or the
/// app did not answer.
pub(crate) fn attrs(
    el: &AXUIElement,
    attributes: &CFArray,
) -> Result<Vec<Option<CFRetained<CFType>>>, AXError> {
    let mut out: *const CFArray = std::ptr::null();
    // SAFETY: `out` is a valid place for one pointer. On success the call stores a +1 array.
    let err = unsafe {
        el.copy_multiple_attribute_values(
            attributes,
            AXCopyMultipleAttributeOptions(0),
            NonNull::from(&mut out),
        )
    };
    if err != AXError::Success {
        return Err(err);
    }
    let Some(array) = NonNull::new(out.cast_mut()) else {
        return Err(AXError::Failure);
    };
    // SAFETY: ownership of the array was handed to us.
    let array: CFRetained<CFArray> = unsafe { CFRetained::from_raw(array) };
    let mut values = Vec::with_capacity(array.count() as usize);
    for i in 0..array.count() {
        // SAFETY: `i` is in bounds, and arrays from this call hold CF objects.
        let raw = unsafe { array.value_at_index(i) } as *const CFType;
        let Some(ptr) = NonNull::new(raw.cast_mut()) else {
            values.push(None);
            continue;
        };
        // SAFETY: the array keeps the object alive while we look at it.
        let value: &CFType = unsafe { ptr.as_ref() };
        // A missing attribute comes back as an AXValue that wraps an error code.
        let missing = value
            .downcast_ref::<AXValue>()
            .is_some_and(|v| unsafe { v.r#type() } == AXValueType::AXError);
        // SAFETY: retaining a live object.
        values.push((!missing).then(|| unsafe { CFRetained::retain(ptr) }));
    }
    Ok(values)
}

pub(crate) fn names(list: &[&'static str]) -> CFRetained<CFArray<CFString>> {
    let owned: Vec<CFRetained<CFString>> = list.iter().map(|s| name(s)).collect();
    CFArray::from_retained_objects(&owned)
}

pub(crate) fn string(value: &CFType) -> Option<String> {
    value.downcast_ref::<CFString>().map(|s| s.to_string())
}

/// A string, or a number written out. Used for element values.
pub(crate) fn text(value: &CFType) -> Option<String> {
    if let Some(s) = string(value) {
        return Some(s);
    }
    if let Some(b) = value.downcast_ref::<CFBoolean>() {
        return Some(if b.as_bool() { "1" } else { "0" }.to_string());
    }
    let n = value.downcast_ref::<CFNumber>()?;
    match (n.as_i64(), n.as_f64()) {
        (Some(i), Some(f)) if (i as f64 - f).abs() < f64::EPSILON => Some(i.to_string()),
        (_, Some(f)) => Some(format!("{f:.3}")),
        (Some(i), None) => Some(i.to_string()),
        _ => None,
    }
}

pub(crate) fn number(value: &CFType) -> Option<f64> {
    value.downcast_ref::<CFNumber>()?.as_f64()
}

pub(crate) fn boolean(value: &CFType) -> Option<bool> {
    if let Some(b) = value.downcast_ref::<CFBoolean>() {
        return Some(b.as_bool());
    }
    value.downcast_ref::<CFNumber>()?.as_i64().map(|n| n != 0)
}

pub(crate) fn point(value: &CFType) -> Option<(f64, f64)> {
    let v = value.downcast_ref::<AXValue>()?;
    let mut p = CGPoint { x: 0.0, y: 0.0 };
    // SAFETY: the type tag matches the storage we pass.
    let ok = unsafe { v.value(AXValueType::CGPoint, NonNull::from(&mut p).cast::<c_void>()) };
    ok.then_some((p.x, p.y))
}

pub(crate) fn size(value: &CFType) -> Option<(f64, f64)> {
    let v = value.downcast_ref::<AXValue>()?;
    let mut s = CGSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: the type tag matches the storage we pass.
    let ok = unsafe { v.value(AXValueType::CGSize, NonNull::from(&mut s).cast::<c_void>()) };
    ok.then_some((s.width, s.height))
}

pub(crate) fn element(value: CFRetained<CFType>) -> Option<Ax> {
    value.downcast::<AXUIElement>().ok()
}

pub(crate) fn elements(value: &CFType) -> Vec<Ax> {
    let Some(array) = value.downcast_ref::<CFArray>() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(array.count() as usize);
    for i in 0..array.count() {
        // SAFETY: `i` is in bounds and the array holds CF objects.
        let raw = unsafe { array.value_at_index(i) } as *const CFType;
        let Some(ptr) = NonNull::new(raw.cast_mut()) else {
            continue;
        };
        // SAFETY: the array keeps the object alive; retaining gives us our own reference.
        let value: CFRetained<CFType> = unsafe { CFRetained::retain(ptr) };
        if let Some(el) = element(value) {
            out.push(el);
        }
    }
    out
}

pub(crate) fn as_type(el: &AXUIElement) -> &CFType {
    el.as_ref()
}

/// An element as a hash map key. Two handles to the same on-screen element compare equal.
#[derive(Clone)]
pub(crate) struct AxKey(pub Ax);

impl PartialEq for AxKey {
    fn eq(&self, other: &Self) -> bool {
        as_type(&self.0) == as_type(&other.0)
    }
}
impl Eq for AxKey {}
impl Hash for AxKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        as_type(&self.0).hash(state)
    }
}
