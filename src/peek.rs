//! Vistazo, como en la barra de Windows: al detenerse en la miniatura de una
//! ventana, Windows la enseña en su sitio y vuelve transparentes las demás, sin
//! activarla ni moverla; al salir, todo queda como estaba. Es la función de DWM que
//! usa la propia barra, que no está documentada: se busca por su número en
//! dwmapi.dll y, si no estuviera, el vistazo no se hace.
use std::sync::OnceLock;

use windows::core::{w, BOOL, HRESULT, PCSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// `DwmpActivateLivePreview(activar, ventana, ventana que queda encima, tipo, 0)`.
type LivePreview = unsafe extern "system" fn(BOOL, HWND, HWND, u32, usize) -> HRESULT;

/// Número de `DwmpActivateLivePreview` en dwmapi.dll.
const ORDINAL: usize = 113;
/// Tipo de vistazo de las miniaturas de la barra.
const PEEK_WINDOW: u32 = 1;

fn live_preview() -> Option<LivePreview> {
    static FUNCTION: OnceLock<Option<usize>> = OnceLock::new();
    let address = *FUNCTION.get_or_init(|| unsafe {
        let module = LoadLibraryW(w!("dwmapi.dll")).ok()?;
        GetProcAddress(module, PCSTR(ORDINAL as *const u8)).map(|f| f as usize)
    });
    // SAFETY: la dirección es la de esa función, con esa firma desde Windows 10.
    address.map(|a| unsafe { std::mem::transmute::<usize, LivePreview>(a) })
}

/// Enseña la ventana `window`; `keep` (el panel de miniaturas) sigue encima.
pub fn show(window: isize, keep: HWND) {
    if let Some(function) = live_preview() {
        unsafe {
            let _ = function(true.into(), HWND(window as *mut _), keep, PEEK_WINDOW, 0);
        }
    }
}

/// Termina el vistazo: las ventanas vuelven a verse como estaban.
pub fn hide() {
    if let Some(function) = live_preview() {
        unsafe {
            let _ = function(
                false.into(),
                HWND::default(),
                HWND::default(),
                PEEK_WINDOW,
                0,
            );
        }
    }
}
