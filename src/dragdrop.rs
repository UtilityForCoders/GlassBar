//! Soltar cosas en el dock, como en la barra de Windows: los archivos soltados
//! sobre un programa se abren con él (se le dan a su propio destino de Shell, el
//! mismo que usa el Explorador al soltarlos sobre el programa) y los programas
//! soltados en un hueco se anclan. Que la ventana de un programa abierto pase al
//! frente al detenerse encima con algo arrastrado lo hace `main`, mirando el
//! cursor: así vale también para lo que no se arrastra con OLE, como las pestañas
//! de los navegadores.
use std::cell::RefCell;

use windows::core::{implement, Ref, Result, HSTRING};
use windows::Win32::Foundation::{POINT, POINTL};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, ReleaseStgMedium, CF_HDROP, DROPEFFECT, DROPEFFECT_LINK,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, DragQueryFileW, IShellItem, SHCreateItemFromParsingName, HDROP,
};

/// Qué hay en el dock bajo el cursor mientras se arrastra.
#[derive(Clone, Debug, PartialEq)]
pub enum Over {
    /// Un programa, con su orden (ruta, acceso directo o `shell:AppsFolder\…`).
    App(String),
    /// Un hueco del dock: ahí se anclan los programas.
    Empty,
    /// Fuera de los programas (bandeja, reloj…): ahí no se suelta nada.
    Nothing,
}

/// Lo que el dock aporta: qué hay en un punto de la pantalla (y que lo marque),
/// que lo deje de marcar y qué hacer con los archivos soltados en un hueco.
pub struct Dock {
    pub over: fn(POINT) -> Over,
    pub leave: fn(),
    pub pin: fn(Vec<String>),
}

#[derive(Default)]
struct State {
    data: Option<IDataObject>,
    /// Programa sobre el que está el cursor y su destino de Shell, si tiene.
    app: Option<(String, Option<IDropTarget>)>,
    over_empty: bool,
}

/// Avisa al destino de Shell del programa que el cursor se fue.
fn leave_app(state: &mut State) {
    if let Some((_, Some(target))) = state.app.take() {
        unsafe {
            let _ = target.DragLeave();
        }
    }
}

#[implement(IDropTarget)]
pub struct DropTarget {
    dock: Dock,
    state: RefCell<State>,
}

impl DropTarget {
    pub fn create(dock: Dock) -> IDropTarget {
        Self {
            dock,
            state: RefCell::default(),
        }
        .into()
    }

    /// Mira qué hay bajo el cursor y deja en `effect` lo que pasaría al soltar.
    fn update(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) {
        let allowed = unsafe { effect.as_ref() }
            .copied()
            .unwrap_or(DROPEFFECT_NONE);
        let over = (self.dock.over)(POINT { x: pt.x, y: pt.y });
        let mut state = self.state.borrow_mut();
        let chosen = match over {
            Over::App(command) => {
                state.over_empty = false;
                let same = state.app.as_ref().is_some_and(|(c, _)| *c == command);
                if same {
                    let mut chosen = allowed;
                    match state.app.as_ref().and_then(|(_, t)| t.as_ref()) {
                        Some(target) => unsafe {
                            if target.DragOver(keys, *pt, &mut chosen).is_err() {
                                chosen = DROPEFFECT_NONE;
                            }
                        },
                        None => chosen = DROPEFFECT_NONE,
                    }
                    chosen
                } else {
                    leave_app(&mut state);
                    let target = shell_target(&command);
                    let mut chosen = allowed;
                    match (&target, &state.data) {
                        (Some(target), Some(data)) => unsafe {
                            if target.DragEnter(data, keys, *pt, &mut chosen).is_err() {
                                chosen = DROPEFFECT_NONE;
                            }
                        },
                        _ => chosen = DROPEFFECT_NONE,
                    }
                    state.app = Some((command, target));
                    chosen
                }
            }
            Over::Empty => {
                leave_app(&mut state);
                state.over_empty = true;
                if state.data.as_ref().is_some_and(has_files) {
                    allowed & DROPEFFECT_LINK
                } else {
                    DROPEFFECT_NONE
                }
            }
            Over::Nothing => {
                leave_app(&mut state);
                state.over_empty = false;
                DROPEFFECT_NONE
            }
        };
        if let Some(effect) = unsafe { effect.as_mut() } {
            *effect = chosen;
        }
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        {
            let mut state = self.state.borrow_mut();
            leave_app(&mut state);
            state.data = data.ok().ok().cloned();
        }
        self.update(keys, pt, effect);
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.update(keys, pt, effect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        {
            let mut state = self.state.borrow_mut();
            leave_app(&mut state);
            *state = State::default();
        }
        (self.dock.leave)();
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Ok(data) = data.ok() {
            self.state.borrow_mut().data = Some(data.clone());
        }
        self.update(keys, pt, effect);
        let state = std::mem::take(&mut *self.state.borrow_mut());
        match (state.app, state.data) {
            // El destino de Shell del programa se encarga: lo abre con lo soltado.
            (Some((_, Some(target))), Some(data)) => unsafe {
                let _ = target.Drop(&data, keys, *pt, effect);
            },
            (None, Some(data)) if state.over_empty => {
                let paths = files(&data);
                if !paths.is_empty() {
                    (self.dock.pin)(paths);
                }
            }
            _ => {}
        }
        (self.dock.leave)();
        Ok(())
    }
}

/// Destino de soltar que el Shell da al programa `command`, el mismo que usa el
/// Explorador cuando se sueltan archivos sobre él. Las órdenes con argumentos (las
/// de algunas apps web) no son elementos de Shell y no tienen.
fn shell_target(command: &str) -> Option<IDropTarget> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(command), None).ok()?;
        item.BindToHandler(None, &BHID_SFUIObject).ok()
    }
}

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// Lo arrastrado trae archivos (y no solo texto o enlaces).
fn has_files(data: &IDataObject) -> bool {
    unsafe { data.QueryGetData(&hdrop_format()) }.is_ok()
}

/// Rutas de los archivos arrastrados.
fn files(data: &IDataObject) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let Ok(mut medium) = data.GetData(&hdrop_format()) else {
            return paths;
        };
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        for i in 0..count {
            let len = DragQueryFileW(drop, i, None);
            let mut wide = vec![0u16; len as usize + 1];
            DragQueryFileW(drop, i, Some(&mut wide));
            paths.push(String::from_utf16_lossy(&wide[..len as usize]));
        }
        ReleaseStgMedium(&mut medium);
    }
    paths
}
