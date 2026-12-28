//! Touch and pen as Windows knows them (InjectSyntheticPointerInput), so that several fingers,
//! pressure and tilt reach the apps.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
    POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_FLAGS, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_NONE, POINTER_FLAG_PRIMARY,
    POINTER_FLAG_UP, POINTER_FLAG_UPDATE, POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PEN_FLAG_NONE, PEN_MASK_PRESSURE,
    PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN, PT_TOUCH,
};

use crate::protocol::{Pen, PenAction, Touch, TouchAction};

const MAX_FINGERS: u32 = 10;
/// Windows ends a contact it hears nothing of, so resting fingers are told again.
const REPEAT: Duration = Duration::from_millis(40);

struct Devices {
    touch: HSYNTHETICPOINTERDEVICE,
    pen: HSYNTHETICPOINTERDEVICE,
    /// Fingers on the glass and where they are.
    down: BTreeMap<u8, (i32, i32)>,
    /// The pen while it is near the glass, and where it is.
    near: Option<(Pen, (i32, i32))>,
}

// Plain handles, only used under the lock.
unsafe impl Send for Devices {}

pub struct Pointers(Arc<Mutex<Devices>>);

impl Pointers {
    /// `None` where Windows has no synthetic pointers (before Windows 10 1809).
    pub fn new() -> Option<Self> {
        // SAFETY: plain calls; Drop gives the devices back.
        let devices = unsafe {
            let touch =
                CreateSyntheticPointerDevice(PT_TOUCH, MAX_FINGERS, POINTER_FEEDBACK_DEFAULT).ok()?;
            let pen = match CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) {
                Ok(pen) => pen,
                Err(_) => {
                    DestroySyntheticPointerDevice(touch);
                    return None;
                }
            };
            Arc::new(Mutex::new(Devices {
                touch,
                pen,
                down: BTreeMap::new(),
                near: None,
            }))
        };
        let weak: Weak<Mutex<Devices>> = Arc::downgrade(&devices);
        thread::Builder::new()
            .name("pointers".into())
            .spawn(move || loop {
                thread::sleep(REPEAT);
                let Some(devices) = weak.upgrade() else { return };
                devices.lock().unwrap().repeat();
            })
            .ok()?;
        Some(Self(devices))
    }

    /// False: Windows did not take it, the mouse has to do.
    pub fn touch(&self, t: Touch, at: (i32, i32)) -> bool {
        self.0.lock().unwrap().finger(t, at)
    }

    pub fn pen(&self, p: Pen, at: (i32, i32)) -> bool {
        self.0.lock().unwrap().pen(p, at)
    }
}

impl Devices {
    fn finger(&mut self, t: Touch, at: (i32, i32)) -> bool {
        let known = self.down.contains_key(&t.id);
        let flags = match t.action {
            TouchAction::Down if known || self.down.len() as u32 >= MAX_FINGERS => return true,
            TouchAction::Down => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            _ if !known => return true,
            TouchAction::Move => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            TouchAction::Up => POINTER_FLAG_UP,
            TouchAction::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
        };
        // a finger is lifted where it was last
        let at = if matches!(t.action, TouchAction::Up | TouchAction::Cancel) { self.down[&t.id] } else { at };
        self.down.insert(t.id, at);
        let sent = self.send_touch(Some((t.id, flags)));
        if matches!(t.action, TouchAction::Up | TouchAction::Cancel) || !sent {
            self.down.remove(&t.id);
        }
        sent
    }

    /// Every finger on the glass belongs into each message, `changed` with its own flags.
    fn send_touch(&self, changed: Option<(u8, POINTER_FLAGS)>) -> bool {
        let first = self.down.keys().next().copied();
        let list: Vec<POINTER_TYPE_INFO> = self
            .down
            .iter()
            .map(|(&id, &(x, y))| {
                let mut flags = match changed {
                    Some((c, flags)) if c == id => flags,
                    _ => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                };
                if first == Some(id) {
                    flags |= POINTER_FLAG_PRIMARY;
                }
                POINTER_TYPE_INFO {
                    r#type: PT_TOUCH,
                    Anonymous: POINTER_TYPE_INFO_0 {
                        touchInfo: POINTER_TOUCH_INFO {
                            pointerInfo: info(PT_TOUCH, id as u32, (x, y), flags),
                            ..Default::default()
                        },
                    },
                }
            })
            .collect();
        // SAFETY: the list lives through the call.
        list.is_empty() || unsafe { InjectSyntheticPointerInput(self.touch, &list) }.is_ok()
    }

    fn pen(&mut self, p: Pen, at: (i32, i32)) -> bool {
        let touching = self.near.is_some_and(|(q, _)| matches!(q.action, PenAction::Down | PenAction::Move));
        let flags = match p.action {
            PenAction::Hover if touching => POINTER_FLAG_UP | POINTER_FLAG_INRANGE,
            PenAction::Hover => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE,
            PenAction::Down | PenAction::Move if touching => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            PenAction::Down => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            PenAction::Move => return true, // never went down
            PenAction::Up if touching => POINTER_FLAG_UP | POINTER_FLAG_INRANGE,
            PenAction::Up => return true,
            PenAction::Leave if touching => POINTER_FLAG_UP,
            PenAction::Leave if self.near.is_some() => POINTER_FLAG_UPDATE,
            PenAction::Leave => return true,
        };
        let at = if p.action == PenAction::Leave { self.near.map_or(at, |(_, at)| at) } else { at };
        let sent = self.send_pen(&p, at, flags);
        self.near = (sent && p.action != PenAction::Leave).then_some((p, at));
        sent
    }

    fn send_pen(&self, p: &Pen, at: (i32, i32), flags: POINTER_FLAGS) -> bool {
        let contact = flags.contains(POINTER_FLAG_INCONTACT);
        let mut held = PEN_FLAG_NONE;
        if p.barrel {
            held |= PEN_FLAG_BARREL;
        }
        if p.eraser {
            held |= if contact { PEN_FLAG_INVERTED | PEN_FLAG_ERASER } else { PEN_FLAG_INVERTED };
        }
        let one = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 {
                penInfo: POINTER_PEN_INFO {
                    pointerInfo: info(PT_PEN, 0, at, flags | POINTER_FLAG_PRIMARY),
                    penFlags: held,
                    penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                    pressure: if contact { (p.pressure.clamp(0.0, 1.0) * 1024.0) as u32 } else { 0 },
                    rotation: 0,
                    tiltX: p.tilt_x.clamp(-90.0, 90.0) as i32,
                    tiltY: p.tilt_y.clamp(-90.0, 90.0) as i32,
                },
            },
        };
        // SAFETY: the entry lives through the call.
        unsafe { InjectSyntheticPointerInput(self.pen, &[one]) }.is_ok()
    }

    fn repeat(&mut self) {
        if !self.down.is_empty() {
            self.send_touch(None);
        }
        if let Some((p, at)) = self.near {
            let contact = matches!(p.action, PenAction::Down | PenAction::Move);
            self.send_pen(&p, at, POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | if contact { POINTER_FLAG_INCONTACT } else { POINTER_FLAG_NONE });
        }
    }
}

fn info(kind: windows::Win32::UI::WindowsAndMessaging::POINTER_INPUT_TYPE, id: u32, (x, y): (i32, i32), flags: POINTER_FLAGS) -> POINTER_INFO {
    POINTER_INFO {
        pointerType: kind,
        pointerId: id,
        ptPixelLocation: POINT { x, y },
        pointerFlags: flags,
        ..Default::default()
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        // nothing stays pressed when the tablet goes away
        for id in self.down.keys().copied().collect::<Vec<_>>() {
            let at = self.down[&id];
            self.finger(Touch { action: TouchAction::Cancel, id, x: 0.0, y: 0.0 }, at);
        }
        if let Some((p, at)) = self.near {
            self.pen(Pen { action: PenAction::Leave, ..p }, at);
        }
        // SAFETY: created in `new`, used nowhere else.
        unsafe {
            DestroySyntheticPointerDevice(self.touch);
            DestroySyntheticPointerDevice(self.pen);
        }
    }
}
