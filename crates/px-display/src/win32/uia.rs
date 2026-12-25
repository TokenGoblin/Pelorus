//! The window in words, for UI Automation: Narrator, voice access and whatever else uses
//! windows for people through it (ADR 100). The other file of this crate that has `unsafe` in
//! it, under the same rule as `win32.rs`.
//!
//! UI Automation asks for the parts of a window by COM: objects of ours, each a pointer to a
//! table of functions for each of the interfaces it has. `windows-sys` has the functions and
//! the numbers of UI Automation and no interfaces, so the tables are written out here, each
//! after its declaration in `UIAutomationCore.h`.
//!
//! Design notes:
//! - An [`Element`] is made for each answer that has one in it and freed with the last
//!   reference to it. It holds the [`Id`] of a thing and no thing: what is asked of it is
//!   looked up in the [`Tree`] of that moment, and one that is gone says so.
//! - It is asked on threads of the system's. So it touches nothing of the window but what is in
//!   [`Shared`]: the tree, which is replaced whole under a lock that is held for no call, and
//!   what is to be done, which is put in a list that the window's own thread sees to.
//! - Nothing is made before the first `WM_GETOBJECT` that asks for it.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering, fence};
use std::sync::{Arc, Mutex, PoisonError};

use px_ui::tell::{Id, Kind, Marks, Part, Thing, Told, Tri, Use, WINDOW};

use windows_sys::Win32::Foundation::{
    E_FAIL, E_NOINTERFACE, E_POINTER, HWND, LPARAM, LRESULT, POINT, S_OK, SysAllocStringLen,
    VARIANT_FALSE, VARIANT_TRUE, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::System::Com::SAFEARRAY;
use windows_sys::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows_sys::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I4, VT_R8,
    VariantClear,
};
use windows_sys::Win32::UI::Accessibility::{
    Assertive, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    ExpandCollapseState_LeafNode, HeadingLevel_None, NavigateDirection_FirstChild,
    NavigateDirection_LastChild, NavigateDirection_NextSibling, NavigateDirection_Parent,
    NavigateDirection_PreviousSibling, Off, Polite, ProviderOptions_ServerSideProvider,
    StructureChangeType_ChildrenInvalidated, ToggleState_Indeterminate, ToggleState_Off,
    ToggleState_On, UIA_AutomationFocusChangedEventId, UIA_AutomationIdPropertyId,
    UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_CustomLandmarkTypeId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_E_ELEMENTNOTAVAILABLE, UIA_E_ELEMENTNOTENABLED,
    UIA_E_INVALIDOPERATION, UIA_EditControlTypeId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ExpandCollapsePatternId, UIA_FormLandmarkTypeId, UIA_FullDescriptionPropertyId,
    UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_HeaderItemControlTypeId,
    UIA_HeadingLevelPropertyId, UIA_HelpTextPropertyId, UIA_HyperlinkControlTypeId,
    UIA_ImageControlTypeId, UIA_InvokePatternId, UIA_IsContentElementPropertyId,
    UIA_IsControlElementPropertyId, UIA_IsDataValidForFormPropertyId, UIA_IsDialogPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_IsRequiredForFormPropertyId, UIA_LandmarkTypePropertyId,
    UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_LiveRegionChangedEventId,
    UIA_LiveSettingPropertyId, UIA_MainLandmarkTypeId, UIA_MenuControlTypeId,
    UIA_MenuItemControlTypeId, UIA_NamePropertyId, UIA_NavigationLandmarkTypeId,
    UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId, UIA_RangeValuePatternId,
    UIA_RangeValueValuePropertyId, UIA_ScrollItemPatternId, UIA_SearchLandmarkTypeId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_SeparatorControlTypeId,
    UIA_SliderControlTypeId, UIA_SpinnerControlTypeId, UIA_StatusBarControlTypeId,
    UIA_TabControlTypeId, UIA_TabItemControlTypeId, UIA_TableControlTypeId, UIA_TextControlTypeId,
    UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ToolBarControlTypeId,
    UIA_TreeControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_ValueValuePropertyId,
    UIA_WindowControlTypeId, UiaAppendRuntimeId, UiaClientsAreListening, UiaDisconnectProvider,
    UiaHostProviderFromHwnd, UiaRaiseAutomationEvent, UiaRaiseAutomationPropertyChangedEvent,
    UiaRaiseStructureChangedEvent, UiaRect, UiaReturnRawElementProvider,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows_sys::core::{BOOL, BSTR, GUID, PCWSTR};

use crate::tree::{News, Step, Tree};

/// Something waits in the list of what is to be done.
pub const WM_USED: u32 = WM_APP + 1;
/// The most that waits there, and the most that is put into a field.
const MOST_USED: usize = 64;
const MOST_WORDS: usize = 1 << 20;

type Unknown = *mut c_void;
type HResult = i32;

/// An error of UI Automation, as functions return it.
const fn failed(code: u32) -> HResult {
    code as HResult
}

const GONE: HResult = failed(UIA_E_ELEMENTNOTAVAILABLE);
const DISABLED: HResult = failed(UIA_E_ELEMENTNOTENABLED);
const NOT_SO: HResult = failed(UIA_E_INVALIDOPERATION);

// -- what the window and the objects have in common ---------------------------------------

pub struct Shared {
    /// The window, as a number: it is only handed back to the system.
    hwnd: isize,
    tree: Mutex<Arc<Tree>>,
    used: Mutex<Vec<(Id, Use)>>,
    /// The window is gone.
    over: AtomicBool,
}

impl Shared {
    pub fn new(hwnd: HWND) -> Arc<Shared> {
        let only = Thing {
            id: WINDOW,
            kind: Kind::Window,
            ..Thing::default()
        };
        let told = Told {
            all: vec![only],
            focus: None,
        };
        Arc::new(Shared {
            hwnd: hwnd as isize,
            tree: Mutex::new(Arc::new(Tree::new(told))),
            used: Mutex::default(),
            over: AtomicBool::new(false),
        })
    }

    fn window(&self) -> HWND {
        self.hwnd as HWND
    }

    fn tree(&self) -> Arc<Tree> {
        let tree = self.tree.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&tree)
    }

    /// Have something used, once the window gets to it.
    fn use_it(&self, id: Id, how: Use) -> HResult {
        if self.over.load(Ordering::Acquire) {
            return GONE;
        }
        {
            let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
            if used.len() >= MOST_USED {
                return E_FAIL;
            }
            used.push((id, how));
        }
        // SAFETY: a message of our own with nothing in it; for a window that is gone the call
        // fails.
        unsafe { PostMessageW(self.window(), WM_USED, 0, 0) };
        S_OK
    }

    /// What is to be done.
    pub fn take_used(&self) -> Vec<(Id, Use)> {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *used)
    }

    /// Answer a `WM_GETOBJECT` that asks for the window.
    pub fn answer(self: &Arc<Shared>, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let root = Element::make(self, WINDOW);
        // SAFETY: the arguments of the message, and a provider of ours that the call takes
        // references of its own to. Ours is given back after it.
        unsafe {
            let answer = UiaReturnRawElementProvider(self.window(), wp, lp, root);
            release::<SIMPLE>(root);
            answer
        }
    }

    /// The window is going, and everything that anybody has of it says so from now on.
    pub fn end(self: &Arc<Shared>) {
        self.over.store(true, Ordering::Release);
        let root = Element::make(self, WINDOW);
        // SAFETY: with no provider the first call lets go of what the system keeps for the
        // window. The second is given a provider of ours, which is given back after it.
        unsafe {
            UiaReturnRawElementProvider(self.window(), 0, 0, null_mut());
            UiaDisconnectProvider(root);
            release::<SIMPLE>(root);
        }
    }

    /// This is what there is now.
    pub fn tell(self: &Arc<Shared>, told: Told) {
        let now = Arc::new(Tree::new(told));
        let old = {
            let mut tree = self.tree.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *tree, Arc::clone(&now))
        };
        // SAFETY: it takes nothing.
        if unsafe { UiaClientsAreListening() } == 0 {
            return;
        }
        for news in now.since(&old) {
            self.raise(news);
        }
    }

    fn raise(self: &Arc<Shared>, news: News) {
        let number = |n: i32| Say::Number(n);
        let changed = match news {
            News::Focus(id) => return self.event(id, UIA_AutomationFocusChangedEventId),
            News::Live(id) => return self.event(id, UIA_LiveRegionChangedEventId),
            News::Inner(id) => {
                let one = Element::make(self, id);
                // SAFETY: a provider of ours, given back after the call, and no runtime id,
                // which only one child that came or went would have.
                unsafe {
                    let what = StructureChangeType_ChildrenInvalidated;
                    UiaRaiseStructureChangedEvent(one, what, null_mut(), 0);
                    release::<SIMPLE>(one);
                }
                return;
            }
            // There is no text pattern that would say where.
            News::Caret(..) => return,
            News::Name(id, was, now) => (id, UIA_NamePropertyId, Say::Words(was), Say::Words(now)),
            News::Value(id, was, now) => {
                let id_of = UIA_ValueValuePropertyId;
                (id, id_of, Say::Words(was), Say::Words(now))
            }
            News::Check(id, was, now) => {
                let (was, now) = (toggle_of(was), toggle_of(now));
                let id_of = UIA_ToggleToggleStatePropertyId;
                (id, id_of, number(was), number(now))
            }
            News::Open(id, was, now) => {
                let id_of = UIA_ExpandCollapseExpandCollapseStatePropertyId;
                let (was, now) = (open_of(Some(was)), open_of(Some(now)));
                (id, id_of, number(was), number(now))
            }
            News::Chosen(id, was, now) => {
                let id_of = UIA_SelectionItemIsSelectedPropertyId;
                (id, id_of, Say::Yes(was), Say::Yes(now))
            }
            News::Amount(id, was, now) => {
                let id_of = UIA_RangeValueValuePropertyId;
                let (was, now) = (whole(was.now), whole(now.now));
                (id, id_of, Say::Real(was), Say::Real(now))
            }
        };
        let (id, property, was, now) = changed;
        let one = Element::make(self, id);
        let (mut was, mut now) = (was.variant(), now.variant());
        // SAFETY: a provider of ours, given back after the call. The call copies what is in the
        // variants, whose strings are ours to free.
        unsafe {
            UiaRaiseAutomationPropertyChangedEvent(one, property, was, now);
            VariantClear(&mut was);
            VariantClear(&mut now);
            release::<SIMPLE>(one);
        }
    }

    fn event(self: &Arc<Shared>, id: Id, event: i32) {
        let one = Element::make(self, id);
        // SAFETY: a provider of ours, given back after the call.
        unsafe {
            UiaRaiseAutomationEvent(one, event);
            release::<SIMPLE>(one);
        }
    }
}

// -- what is said of a thing --------------------------------------------------------------

/// Thousandths, as the number that they are.
fn whole(thousandths: i64) -> f64 {
    thousandths as f64 / 1000.0
}

fn toggle_of(t: Tri) -> i32 {
    match t {
        Tri::Off => ToggleState_Off,
        Tri::On => ToggleState_On,
        Tri::Partly => ToggleState_Indeterminate,
    }
}

fn open_of(open: Option<bool>) -> i32 {
    match open {
        Some(true) => ExpandCollapseState_Expanded,
        Some(false) => ExpandCollapseState_Collapsed,
        None => ExpandCollapseState_LeafNode,
    }
}

fn control_of(kind: Kind) -> i32 {
    match kind {
        Kind::Window | Kind::Dialog => UIA_WindowControlTypeId,
        Kind::Document => UIA_DocumentControlTypeId,
        Kind::Group | Kind::Part(_) => UIA_GroupControlTypeId,
        Kind::Heading(_) | Kind::Text => UIA_TextControlTypeId,
        Kind::Picture => UIA_ImageControlTypeId,
        Kind::Link => UIA_HyperlinkControlTypeId,
        Kind::Button => UIA_ButtonControlTypeId,
        Kind::Field => UIA_EditControlTypeId,
        Kind::Check => UIA_CheckBoxControlTypeId,
        Kind::Radio => UIA_RadioButtonControlTypeId,
        Kind::Choice => UIA_ComboBoxControlTypeId,
        Kind::List => UIA_ListControlTypeId,
        Kind::Item => UIA_ListItemControlTypeId,
        Kind::Table => UIA_TableControlTypeId,
        Kind::Row | Kind::Cell => UIA_DataItemControlTypeId,
        Kind::Head => UIA_HeaderItemControlTypeId,
        Kind::Tabs => UIA_TabControlTypeId,
        Kind::Tab => UIA_TabItemControlTypeId,
        Kind::Bar => UIA_ToolBarControlTypeId,
        Kind::Menu => UIA_MenuControlTypeId,
        Kind::MenuItem => UIA_MenuItemControlTypeId,
        Kind::Slider => UIA_SliderControlTypeId,
        Kind::Stepper => UIA_SpinnerControlTypeId,
        Kind::Progress => UIA_ProgressBarControlTypeId,
        Kind::Tree => UIA_TreeControlTypeId,
        Kind::TreeItem => UIA_TreeItemControlTypeId,
        Kind::Line => UIA_SeparatorControlTypeId,
        Kind::Status => UIA_StatusBarControlTypeId,
    }
}

/// What is said for a property, and in what form.
enum Say {
    /// Nothing: the system says what there is to say.
    Nothing,
    Number(i32),
    Yes(bool),
    Real(f64),
    Words(String),
}

/// A string as COM has it. Whoever it is given to frees it.
fn bstr(words: &str) -> BSTR {
    let wide: Vec<u16> = words.encode_utf16().collect();
    let long = u32::try_from(wide.len()).unwrap_or(0);
    // SAFETY: `wide` has as many units as are said, and they are copied.
    unsafe { SysAllocStringLen(wide.as_ptr(), long) }
}

impl Say {
    fn variant(self) -> VARIANT {
        let (vt, value) = match self {
            Say::Nothing => (VT_EMPTY, VARIANT_0_0_0 { llVal: 0 }),
            Say::Number(n) => (VT_I4, VARIANT_0_0_0 { lVal: n }),
            Say::Yes(is) => {
                let is = if is { VARIANT_TRUE } else { VARIANT_FALSE };
                (VT_BOOL, VARIANT_0_0_0 { boolVal: is })
            }
            Say::Real(v) => (VT_R8, VARIANT_0_0_0 { dblVal: v }),
            Say::Words(w) => (VT_BSTR, VARIANT_0_0_0 { bstrVal: bstr(&w) }),
        };
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: VARIANT_0_0 {
                    vt,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: value,
                },
            },
        }
    }
}

fn say(tree: &Tree, t: &Thing, property: i32) -> Say {
    let words = |w: &str| {
        if w.is_empty() {
            Say::Nothing
        } else {
            Say::Words(w.to_owned())
        }
    };
    #[allow(non_upper_case_globals)]
    match property {
        UIA_ControlTypePropertyId => Say::Number(control_of(t.kind)),
        UIA_NamePropertyId => words(&t.name),
        UIA_AutomationIdPropertyId => Say::Words(format!("{}.{}", t.id.whose, t.id.key)),
        UIA_FullDescriptionPropertyId | UIA_HelpTextPropertyId => words(&t.about),
        UIA_HasKeyboardFocusPropertyId => Say::Yes(tree.focus() == Some(t.id)),
        UIA_IsKeyboardFocusablePropertyId => Say::Yes(t.is.has(Marks::STOP)),
        UIA_IsEnabledPropertyId => Say::Yes(!t.is.has(Marks::OFF)),
        UIA_IsPasswordPropertyId => Say::Yes(t.is.has(Marks::SECRET)),
        UIA_IsOffscreenPropertyId => Say::Yes(t.place.is_empty()),
        UIA_IsRequiredForFormPropertyId => Say::Yes(t.is.has(Marks::NEEDED)),
        UIA_IsDataValidForFormPropertyId => Say::Yes(!t.is.has(Marks::WRONG)),
        UIA_IsDialogPropertyId => Say::Yes(t.kind == Kind::Dialog),
        UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => {
            Say::Yes(!tree.is_said(t.id))
        }
        UIA_HeadingLevelPropertyId => match t.kind {
            Kind::Heading(n) => Say::Number(HeadingLevel_None + i32::from(n.clamp(1, 9))),
            _ => Say::Nothing,
        },
        UIA_LandmarkTypePropertyId => match t.kind {
            Kind::Part(part) => Say::Number(match part {
                Part::Main => UIA_MainLandmarkTypeId,
                Part::Navigation => UIA_NavigationLandmarkTypeId,
                Part::Search => UIA_SearchLandmarkTypeId,
                Part::Form => UIA_FormLandmarkTypeId,
                Part::Other => UIA_CustomLandmarkTypeId,
            }),
            _ => Say::Nothing,
        },
        UIA_LiveSettingPropertyId => {
            Say::Number(match (t.is.has(Marks::LIVE), t.is.has(Marks::URGENT)) {
                (true, true) => Assertive,
                (true, false) => Polite,
                _ => Off,
            })
        }
        _ => Say::Nothing,
    }
}

/// Which of the interfaces that do something a thing has.
fn has(t: &Thing, face: usize) -> bool {
    let is_chosen = t.chosen.is_some();
    match face {
        INVOKE => t.is.has(Marks::PRESSED) && t.check.is_none() && !is_chosen,
        TOGGLE => t.check.is_some() && t.kind != Kind::Radio,
        VALUE => t.value.is_some() || t.kind == Kind::Field,
        RANGE => t.amount.is_some(),
        EXPAND => t.open.is_some(),
        CHOICE => is_chosen,
        SCROLL => t.id.whose != 0,
        _ => false,
    }
}

// -- the objects --------------------------------------------------------------------------

const SIMPLE: usize = 0;
const FRAGMENT: usize = 1;
const ROOT: usize = 2;
const INVOKE: usize = 3;
const TOGGLE: usize = 4;
const VALUE: usize = 5;
const RANGE: usize = 6;
const EXPAND: usize = 7;
const CHOICE: usize = 8;
const SCROLL: usize = 9;
const FACES: usize = 10;

const IID_UNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
/// The interfaces, in the order of the constants above.
const IIDS: [GUID; FACES] = [
    GUID::from_u128(0xd6dd68d1_86fd_4332_8666_9abedea2d24c),
    GUID::from_u128(0xf7063da8_8359_439c_9297_bbc5299a7d87),
    GUID::from_u128(0x620ce2a5_ab8f_40a9_86cb_de3c75599b58),
    GUID::from_u128(0x54fcb24b_e18e_47a2_b4d3_eccbe77599a2),
    GUID::from_u128(0x56d00bd0_c4f4_433c_a836_1a52a57e0892),
    GUID::from_u128(0xc7935180_6fb3_4201_b174_7df73adbf64a),
    GUID::from_u128(0x36dc7aef_33e6_4691_afe1_2be7274b3d33),
    GUID::from_u128(0xd847d3a5_cab0_4a98_8c32_ecb45c59ad24),
    GUID::from_u128(0x2acad808_b2d4_452d_a407_91ff1ad167b2),
    GUID::from_u128(0x2360c714_4bf1_4b26_ba65_9b21316127eb),
];

fn is_same(a: &GUID, b: &GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}

/// One thing as COM has it. A pointer to it is one to one of its `faces`, and that points to
/// the table of the interface.
#[repr(C)]
struct Element {
    faces: [*const c_void; FACES],
    count: AtomicU32,
    id: Id,
    shared: Arc<Shared>,
}

impl Element {
    /// One with one reference, which is the caller's to give back.
    fn make(shared: &Arc<Shared>, id: Id) -> Unknown {
        let faces = [
            (&raw const SIMPLE_TABLE).cast(),
            (&raw const FRAGMENT_TABLE).cast(),
            (&raw const ROOT_TABLE).cast(),
            (&raw const INVOKE_TABLE).cast(),
            (&raw const TOGGLE_TABLE).cast(),
            (&raw const VALUE_TABLE).cast(),
            (&raw const RANGE_TABLE).cast(),
            (&raw const EXPAND_TABLE).cast(),
            (&raw const CHOICE_TABLE).cast(),
            (&raw const SCROLL_TABLE).cast(),
        ];
        let one = Box::new(Element {
            faces,
            count: AtomicU32::new(1),
            id,
            shared: Arc::clone(shared),
        });
        // The first face is where it begins.
        Box::into_raw(one).cast()
    }

    /// The tree of now, while there is a window.
    fn tree(&self) -> Option<Arc<Tree>> {
        let is_over = self.shared.over.load(Ordering::Acquire);
        (!is_over).then(|| self.shared.tree())
    }

    /// What `f` makes of the thing as it is now.
    fn with<T>(&self, f: impl FnOnce(&Tree, &Thing) -> T) -> Result<T, HResult> {
        let tree = self.tree().ok_or(GONE)?;
        let thing = tree.thing(self.id).ok_or(GONE)?;
        Ok(f(&tree, thing))
    }

    /// Have it used, if it is there, can be used, and `is` says that this can be done to it.
    fn used(&self, how: Use, is: impl FnOnce(&Thing) -> bool) -> HResult {
        let may = self.with(|_, t| {
            if t.is.has(Marks::OFF) && how != Use::Show {
                Err(DISABLED)
            } else if !is(t) {
                Err(NOT_SO)
            } else {
                Ok(())
            }
        });
        match may.and_then(|m| m) {
            Ok(()) => self.shared.use_it(self.id, how),
            Err(e) => e,
        }
    }
}

/// The element that a pointer to its face `N` is of.
///
/// # Safety
/// `this` is such a pointer, and the caller has a reference to it for as long as it uses what
/// it gets.
unsafe fn element<'a, const N: usize>(this: Unknown) -> &'a Element {
    // SAFETY: the faces are what an element begins with, one after the other, so its own
    // address is `N` of them before that of this one, in the same allocation.
    unsafe { &*this.cast::<*const c_void>().sub(N).cast::<Element>() }
}

/// Put an answer where it is wanted.
///
/// # Safety
/// `out` is null or can be written to.
unsafe fn give<T>(out: *mut T, answer: Result<T, HResult>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    match answer {
        Ok(v) => {
            // SAFETY: as the caller has it. What was there is no value of ours to drop.
            unsafe { out.write(v) };
            S_OK
        }
        Err(e) => e,
    }
}

// -- IUnknown, once for each face ---------------------------------------------------------
//
// Everything from here on is called through the tables by the system alone.

/// # Safety
/// COM's `QueryInterface`: `this` is a pointer to face `N` with a reference to it, `iid` points
/// to a GUID and `out` to room for a pointer.
unsafe extern "system" fn query<const N: usize>(
    this: Unknown,
    iid: *const GUID,
    out: *mut Unknown,
) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: by the contract above. The answer is a pointer to a face of the same element,
    // which has another reference from here on.
    unsafe {
        out.write(null_mut());
        let e = element::<N>(this);
        let iid = &*iid;
        let mut face = IIDS.iter().position(|i| is_same(i, iid));
        if is_same(iid, &IID_UNKNOWN) {
            face = Some(SIMPLE);
        }
        let is_there = |face: &usize| match *face {
            SIMPLE | FRAGMENT => true,
            ROOT => e.id == WINDOW,
            does => e.with(|_, t| has(t, does)).unwrap_or(false),
        };
        let Some(face) = face.filter(is_there) else {
            return E_NOINTERFACE;
        };
        e.count.fetch_add(1, Ordering::Relaxed);
        let begin = this.cast::<*const c_void>().sub(N);
        out.write(begin.add(face).cast());
    }
    S_OK
}

/// # Safety
/// COM's `AddRef`: `this` is a pointer to face `N` with a reference to it.
unsafe extern "system" fn add_ref<const N: usize>(this: Unknown) -> u32 {
    // SAFETY: by the contract above.
    unsafe { element::<N>(this).count.fetch_add(1, Ordering::Relaxed) + 1 }
}

/// # Safety
/// COM's `Release`: `this` is a pointer to face `N`, and the reference to it that the caller
/// has is given back.
unsafe extern "system" fn release<const N: usize>(this: Unknown) -> u32 {
    // SAFETY: by the contract above. With the last reference nobody else has the element, and
    // it is freed as the box that it was made as, once everything done with it before is seen.
    unsafe {
        let was = element::<N>(this).count.fetch_sub(1, Ordering::Release);
        if was == 1 {
            fence(Ordering::Acquire);
            let begin = this.cast::<*const c_void>().sub(N).cast::<Element>();
            drop(Box::from_raw(begin));
        }
        was - 1
    }
}

/// The table of an interface: `IUnknown`'s, and then its own.
#[repr(C)]
struct Table<T> {
    query: unsafe extern "system" fn(Unknown, *const GUID, *mut Unknown) -> HResult,
    add_ref: unsafe extern "system" fn(Unknown) -> u32,
    release: unsafe extern "system" fn(Unknown) -> u32,
    own: T,
}

const fn table<const N: usize, T>(own: T) -> Table<T> {
    Table {
        query: query::<N>,
        add_ref: add_ref::<N>,
        release: release::<N>,
        own,
    }
}

type Get<T> = unsafe extern "system" fn(Unknown, *mut T) -> HResult;
type Do = unsafe extern "system" fn(Unknown) -> HResult;

// -- IRawElementProviderSimple ------------------------------------------------------------

#[repr(C)]
struct Simple {
    options: Get<i32>,
    pattern: unsafe extern "system" fn(Unknown, i32, *mut Unknown) -> HResult,
    property: unsafe extern "system" fn(Unknown, i32, *mut VARIANT) -> HResult,
    host: Get<Unknown>,
}

static SIMPLE_TABLE: Table<Simple> = table::<SIMPLE, _>(Simple {
    options,
    pattern,
    property,
    host,
});

/// # Safety
/// `get_ProviderOptions`, called through [`SIMPLE_TABLE`].
unsafe extern "system" fn options(_: Unknown, out: *mut i32) -> HResult {
    // SAFETY: `out` is room for the answer.
    unsafe { give(out, Ok(ProviderOptions_ServerSideProvider)) }
}

/// # Safety
/// `GetPatternProvider`, called through [`SIMPLE_TABLE`].
unsafe extern "system" fn pattern(this: Unknown, which: i32, out: *mut Unknown) -> HResult {
    #[allow(non_upper_case_globals)]
    let face = match which {
        UIA_InvokePatternId => Some(INVOKE),
        UIA_TogglePatternId => Some(TOGGLE),
        UIA_ValuePatternId => Some(VALUE),
        UIA_RangeValuePatternId => Some(RANGE),
        UIA_ExpandCollapsePatternId => Some(EXPAND),
        UIA_SelectionItemPatternId => Some(CHOICE),
        UIA_ScrollItemPatternId => Some(SCROLL),
        _ => None,
    };
    // SAFETY: `this` is a pointer to the first face, `iid` one of ours and `out` room for a
    // pointer. That it is not there is no error.
    unsafe {
        let Some(iid) = face.and_then(|f| IIDS.get(f)) else {
            return give(out, Ok(null_mut()));
        };
        match query::<SIMPLE>(this, iid, out) {
            E_NOINTERFACE => S_OK,
            other => other,
        }
    }
}

/// # Safety
/// `GetPropertyValue`, called through [`SIMPLE_TABLE`].
unsafe extern "system" fn property(this: Unknown, which: i32, out: *mut VARIANT) -> HResult {
    // SAFETY: `this` is a pointer to the first face and `out` room for the answer, whose
    // string, if it has one, is the caller's to free.
    unsafe {
        let said = element::<SIMPLE>(this).with(|tree, t| say(tree, t, which));
        give(out, said.map(Say::variant))
    }
}

/// # Safety
/// `get_HostRawElementProvider`, called through [`SIMPLE_TABLE`].
unsafe extern "system" fn host(this: Unknown, out: *mut Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the first face and `out` room for a pointer, which the
    // system fills in for the window itself.
    unsafe {
        let e = element::<SIMPLE>(this);
        let null = give(out, Ok(null_mut()));
        if null != S_OK || e.id != WINDOW {
            return null;
        }
        UiaHostProviderFromHwnd(e.shared.window(), out)
    }
}

// -- IRawElementProviderFragment ----------------------------------------------------------

#[repr(C)]
struct Fragment {
    navigate: unsafe extern "system" fn(Unknown, i32, *mut Unknown) -> HResult,
    runtime_id: Get<*mut SAFEARRAY>,
    rectangle: Get<UiaRect>,
    roots: Get<*mut SAFEARRAY>,
    focus: Do,
    root: Get<Unknown>,
}

static FRAGMENT_TABLE: Table<Fragment> = table::<FRAGMENT, _>(Fragment {
    navigate,
    runtime_id,
    rectangle,
    roots,
    focus,
    root,
});

/// A pointer to a new element's face `face`, with the reference that goes with it.
fn new_face(shared: &Arc<Shared>, id: Id, face: usize) -> Unknown {
    let begin = Element::make(shared, id).cast::<*const c_void>();
    // SAFETY: `face` is one of the constants above, so it is within what was just made.
    unsafe { begin.add(face).cast() }
}

/// # Safety
/// `Navigate`, called through [`FRAGMENT_TABLE`].
unsafe extern "system" fn navigate(this: Unknown, way: i32, out: *mut Unknown) -> HResult {
    #[allow(non_upper_case_globals)]
    let way = match way {
        NavigateDirection_Parent => Some(Step::Out),
        NavigateDirection_NextSibling => Some(Step::Next),
        NavigateDirection_PreviousSibling => Some(Step::Before),
        NavigateDirection_FirstChild => Some(Step::First),
        NavigateDirection_LastChild => Some(Step::Last),
        _ => None,
    };
    // SAFETY: `this` is a pointer to the second face and `out` room for a pointer.
    unsafe {
        let e = element::<FRAGMENT>(this);
        let to = e.with(|tree, t| way.and_then(|w| tree.step(t.id, w)));
        let to = to.map(|to| to.map_or(null_mut(), |id| new_face(&e.shared, id, FRAGMENT)));
        give(out, to)
    }
}

/// # Safety
/// `GetRuntimeId`, called through [`FRAGMENT_TABLE`].
unsafe extern "system" fn runtime_id(this: Unknown, out: *mut *mut SAFEARRAY) -> HResult {
    // SAFETY: `this` is a pointer to the second face and `out` room for a pointer. The array
    // has room for as many numbers as are put in it, each copied from one that is there.
    unsafe {
        let id = element::<FRAGMENT>(this).id;
        // The window's own is the system's to say.
        if id == WINDOW {
            return give(out, Ok(null_mut()));
        }
        let parts = [
            UiaAppendRuntimeId as i32,
            id.whose as i32,
            (id.key >> 32) as i32,
            id.key as i32,
        ];
        let array = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
        if array.is_null() {
            return E_FAIL;
        }
        for (i, part) in (0i32..).zip(&parts) {
            SafeArrayPutElement(array, &i, std::ptr::from_ref(part).cast());
        }
        give(out, Ok(array))
    }
}

/// # Safety
/// `get_BoundingRectangle`, called through [`FRAGMENT_TABLE`].
unsafe extern "system" fn rectangle(this: Unknown, out: *mut UiaRect) -> HResult {
    // SAFETY: `this` is a pointer to the second face, `out` room for the answer, and `corner`
    // a point that the call moves to where the window is.
    unsafe {
        let e = element::<FRAGMENT>(this);
        let r = e.with(|_, t| t.place);
        let mut corner = POINT { x: 0, y: 0 };
        ClientToScreen(e.shared.window(), &mut corner);
        give(
            out,
            r.map(|r| {
                // Nothing is nowhere.
                let at = if r.is_empty() {
                    (0, 0)
                } else {
                    (corner.x, corner.y)
                };
                UiaRect {
                    left: f64::from(r.x) + f64::from(at.0),
                    top: f64::from(r.y) + f64::from(at.1),
                    width: f64::from(r.w),
                    height: f64::from(r.h),
                }
            }),
        )
    }
}

/// # Safety
/// `GetEmbeddedFragmentRoots`, called through [`FRAGMENT_TABLE`].
unsafe extern "system" fn roots(_: Unknown, out: *mut *mut SAFEARRAY) -> HResult {
    // SAFETY: `out` is room for a pointer.
    unsafe { give(out, Ok(null_mut())) }
}

/// # Safety
/// `SetFocus`, called through [`FRAGMENT_TABLE`].
unsafe extern "system" fn focus(this: Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the second face.
    let e = unsafe { element::<FRAGMENT>(this) };
    if e.id == WINDOW {
        return S_OK;
    }
    e.used(Use::Focus, |t| t.is.has(Marks::STOP))
}

/// # Safety
/// `get_FragmentRoot`, called through [`FRAGMENT_TABLE`].
unsafe extern "system" fn root(this: Unknown, out: *mut Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the second face and `out` room for a pointer.
    unsafe {
        let e = element::<FRAGMENT>(this);
        let there = e.tree().ok_or(GONE);
        give(out, there.map(|_| new_face(&e.shared, WINDOW, ROOT)))
    }
}

// -- IRawElementProviderFragmentRoot ------------------------------------------------------

#[repr(C)]
struct Root {
    from_point: unsafe extern "system" fn(Unknown, f64, f64, *mut Unknown) -> HResult,
    focused: Get<Unknown>,
}

static ROOT_TABLE: Table<Root> = table::<ROOT, _>(Root {
    from_point,
    focused,
});

/// # Safety
/// `ElementProviderFromPoint`, called through [`ROOT_TABLE`].
unsafe extern "system" fn from_point(this: Unknown, x: f64, y: f64, out: *mut Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the third face, `out` room for a pointer, and `at` a
    // point that the call moves to where it is in the window.
    unsafe {
        let e = element::<ROOT>(this);
        let mut at = POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        };
        ScreenToClient(e.shared.window(), &mut at);
        let there = e.with(|tree, _| tree.at(at.x, at.y));
        let there = there.map(|id| id.map_or(null_mut(), |id| new_face(&e.shared, id, FRAGMENT)));
        give(out, there)
    }
}

/// # Safety
/// `GetFocus`, called through [`ROOT_TABLE`].
unsafe extern "system" fn focused(this: Unknown, out: *mut Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the third face and `out` room for a pointer.
    unsafe {
        let e = element::<ROOT>(this);
        let there = e.with(|tree, _| tree.focus().filter(|f| *f != WINDOW));
        let there = there.map(|id| id.map_or(null_mut(), |id| new_face(&e.shared, id, FRAGMENT)));
        give(out, there)
    }
}

// -- what can be done ---------------------------------------------------------------------

#[repr(C)]
struct Invoke {
    invoke: Do,
}

static INVOKE_TABLE: Table<Invoke> = table::<INVOKE, _>(Invoke {
    invoke: press::<INVOKE>,
});

/// # Safety
/// `Invoke`, `Toggle`, `Select` or `AddToSelection`, called through the table of face `N`.
unsafe extern "system" fn press<const N: usize>(this: Unknown) -> HResult {
    // SAFETY: `this` is a pointer to face `N`.
    unsafe { element::<N>(this) }.used(Use::Press, |t| has(t, N))
}

#[repr(C)]
struct Toggle {
    toggle: Do,
    state: Get<i32>,
}

static TOGGLE_TABLE: Table<Toggle> = table::<TOGGLE, _>(Toggle {
    toggle: press::<TOGGLE>,
    state: toggled,
});

/// # Safety
/// `get_ToggleState`, called through [`TOGGLE_TABLE`].
unsafe extern "system" fn toggled(this: Unknown, out: *mut i32) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table and `out` room for the answer.
    unsafe {
        let state = element::<TOGGLE>(this).with(|_, t| toggle_of(t.check.unwrap_or(Tri::Off)));
        give(out, state)
    }
}

#[repr(C)]
struct Value {
    set: unsafe extern "system" fn(Unknown, PCWSTR) -> HResult,
    value: Get<BSTR>,
    is_fixed: Get<BOOL>,
}

static VALUE_TABLE: Table<Value> = table::<VALUE, _>(Value {
    set: fill,
    value,
    is_fixed: is_fixed::<VALUE>,
});

/// # Safety
/// `IValueProvider::SetValue`, called through [`VALUE_TABLE`].
unsafe extern "system" fn fill(this: Unknown, words: PCWSTR) -> HResult {
    if words.is_null() {
        return E_POINTER;
    }
    let mut units = Vec::new();
    // SAFETY: `words` is a string that ends with a NUL, and nothing after that is read.
    unsafe {
        for i in 0..MOST_WORDS {
            match words.add(i).read() {
                0 => break,
                unit => units.push(unit),
            }
        }
    }
    let how = Use::Fill(String::from_utf16_lossy(&units));
    // SAFETY: `this` is a pointer to the face of the table.
    let e = unsafe { element::<VALUE>(this) };
    e.used(how, |t| t.kind == Kind::Field && !t.is.has(Marks::FIXED))
}

/// # Safety
/// `IValueProvider::get_Value`, called through [`VALUE_TABLE`].
unsafe extern "system" fn value(this: Unknown, out: *mut BSTR) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table and `out` room for a string, which
    // is the caller's to free.
    unsafe {
        let said = element::<VALUE>(this).with(|_, t| t.value.clone().unwrap_or_default());
        give(out, said.map(|w| bstr(&w)))
    }
}

/// # Safety
/// `get_IsReadOnly`, called through the table of face `N`.
unsafe extern "system" fn is_fixed<const N: usize>(this: Unknown, out: *mut BOOL) -> HResult {
    let is = |t: &Thing| {
        let takes = match N {
            VALUE => t.kind == Kind::Field,
            _ => t.kind == Kind::Slider,
        };
        !takes || t.is.has(Marks::FIXED) || t.is.has(Marks::OFF)
    };
    // SAFETY: `this` is a pointer to face `N` and `out` room for the answer.
    unsafe {
        let said = element::<N>(this).with(|_, t| BOOL::from(is(t)));
        give(out, said)
    }
}

#[repr(C)]
struct Range {
    set: unsafe extern "system" fn(Unknown, f64) -> HResult,
    now: Get<f64>,
    is_fixed: Get<BOOL>,
    most: Get<f64>,
    least: Get<f64>,
    large: Get<f64>,
    small: Get<f64>,
}

static RANGE_TABLE: Table<Range> = table::<RANGE, _>(Range {
    set: slide,
    now: amount::<NOW>,
    is_fixed: is_fixed::<RANGE>,
    most: amount::<MOST>,
    least: amount::<LEAST>,
    large: amount::<LARGE>,
    small: amount::<SMALL>,
});

const NOW: u8 = 0;
const MOST: u8 = 1;
const LEAST: u8 = 2;
const LARGE: u8 = 3;
const SMALL: u8 = 4;

/// # Safety
/// `IRangeValueProvider::SetValue`, called through [`RANGE_TABLE`].
unsafe extern "system" fn slide(this: Unknown, to: f64) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table.
    let e = unsafe { element::<RANGE>(this) };
    let is = |t: &Thing| {
        let within = |a: px_ui::tell::Amount| (whole(a.least)..=whole(a.most)).contains(&to);
        t.kind == Kind::Slider && !t.is.has(Marks::FIXED) && t.amount.is_some_and(within)
    };
    e.used(Use::Amount((to * 1000.0).round() as i64), is)
}

/// # Safety
/// One of the numbers of `IRangeValueProvider`, called through [`RANGE_TABLE`].
unsafe extern "system" fn amount<const WHICH: u8>(this: Unknown, out: *mut f64) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table and `out` room for the answer.
    unsafe {
        let said = element::<RANGE>(this).with(|_, t| {
            t.amount.map_or(0.0, |a| {
                let long = whole(a.most) - whole(a.least);
                match WHICH {
                    NOW => whole(a.now),
                    MOST => whole(a.most),
                    LEAST => whole(a.least),
                    LARGE => long / 10.0,
                    _ => long / 100.0,
                }
            })
        });
        give(out, said)
    }
}

#[repr(C)]
struct Expand {
    expand: Do,
    collapse: Do,
    state: Get<i32>,
}

static EXPAND_TABLE: Table<Expand> = table::<EXPAND, _>(Expand {
    expand: open::<true>,
    collapse: open::<false>,
    state: opened,
});

/// # Safety
/// `Expand` or `Collapse`, called through [`EXPAND_TABLE`].
unsafe extern "system" fn open<const OPEN: bool>(this: Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table.
    let e = unsafe { element::<EXPAND>(this) };
    match e.with(|_, t| t.open) {
        Ok(Some(is)) if is == OPEN => S_OK,
        _ => e.used(Use::Press, |t| t.open.is_some()),
    }
}

/// # Safety
/// `get_ExpandCollapseState`, called through [`EXPAND_TABLE`].
unsafe extern "system" fn opened(this: Unknown, out: *mut i32) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table and `out` room for the answer.
    unsafe { give(out, element::<EXPAND>(this).with(|_, t| open_of(t.open))) }
}

#[repr(C)]
struct Choice {
    select: Do,
    add: Do,
    remove: Do,
    is_selected: Get<BOOL>,
    around: Get<Unknown>,
}

static CHOICE_TABLE: Table<Choice> = table::<CHOICE, _>(Choice {
    select: press::<CHOICE>,
    add: press::<CHOICE>,
    remove: unchoose,
    is_selected,
    around,
});

/// # Safety
/// `RemoveFromSelection`, called through [`CHOICE_TABLE`].
unsafe extern "system" fn unchoose(_: Unknown) -> HResult {
    // One of several is always chosen.
    NOT_SO
}

/// # Safety
/// `get_IsSelected`, called through [`CHOICE_TABLE`].
unsafe extern "system" fn is_selected(this: Unknown, out: *mut BOOL) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table and `out` room for the answer.
    unsafe {
        let is = element::<CHOICE>(this).with(|_, t| BOOL::from(t.chosen == Some(true)));
        give(out, is)
    }
}

/// # Safety
/// `get_SelectionContainer`, called through [`CHOICE_TABLE`].
unsafe extern "system" fn around(this: Unknown, out: *mut Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table and `out` room for a pointer.
    unsafe {
        let e = element::<CHOICE>(this);
        let up = e.with(|tree, t| tree.step(t.id, Step::Out));
        let up = up.map(|id| id.map_or(null_mut(), |id| Element::make(&e.shared, id)));
        give(out, up)
    }
}

#[repr(C)]
struct Scroll {
    into_view: Do,
}

static SCROLL_TABLE: Table<Scroll> = table::<SCROLL, _>(Scroll { into_view });

/// # Safety
/// `ScrollIntoView`, called through [`SCROLL_TABLE`].
unsafe extern "system" fn into_view(this: Unknown) -> HResult {
    // SAFETY: `this` is a pointer to the face of the table.
    unsafe { element::<SCROLL>(this) }.used(Use::Show, |_| true)
}
