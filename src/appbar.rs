//! Barras de aplicación: Windows reserva su franja y las ventanas maximizadas no
//! la tapan. Las usan el dock en el modo "siempre visible" (abajo) y la barra
//! superior (arriba).
use std::cell::Cell;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};

/// Aviso de Windows de que cambió alguna barra (`ABN_POSCHANGED`): hay que volver a
/// pedir el sitio.
pub const ABN_POSCHANGED: usize = 1;
/// Aviso de Windows de que se abrió (`lParam` distinto de 0) o se cerró una app a
/// pantalla completa en el monitor de la barra.
pub const ABN_FULLSCREENAPP: usize = 2;

pub struct AppBar {
    hwnd: HWND,
    /// La última franja que se pidió con `ABM_SETPOS`, y cuándo.
    placed: Cell<Option<(RECT, Instant)>>,
    /// Monitor y borde de esa franja, para devolver el área de trabajo al quitarla.
    spot: Cell<Option<(RECT, bool)>>,
    /// Límite de las veces que se fuerza el área de trabajo (ver `keep`).
    backoff: Cell<Backoff>,
}

/// Cuántas veces, como mucho, se fuerza el área de trabajo en `FORCE_WINDOW`; si
/// Explorer la deshace más, se deja de forzar durante `FORCE_PAUSE`.
const FORCE_MAX: u32 = 3;
const FORCE_WINDOW: Duration = Duration::from_secs(60);
const FORCE_PAUSE: Duration = Duration::from_secs(300);

/// Cuándo se puede volver a forzar el área de trabajo, para no pelearse sin fin
/// con Explorer si él la vuelve a calcular sin la franja.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Backoff {
    /// La última vez que se forzó.
    last: Option<Instant>,
    /// Desde cuándo se cuentan las veces, y cuántas van.
    since: Option<Instant>,
    count: u32,
    /// Hasta cuándo no se fuerza más.
    paused_until: Option<Instant>,
}

impl Backoff {
    /// Si se puede forzar ahora (y lo apunta).
    fn allow(&mut self, now: Instant) -> bool {
        if self.paused_until.is_some_and(|until| now < until) {
            return false;
        }
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < SETPOS_RETRY)
        {
            return false;
        }
        if self
            .since
            .is_none_or(|since| now.duration_since(since) >= FORCE_WINDOW)
        {
            self.since = Some(now);
            self.count = 0;
        }
        if self.count >= FORCE_MAX {
            self.paused_until = Some(now + FORCE_PAUSE);
            self.since = None;
            return false;
        }
        self.count += 1;
        self.last = Some(now);
        true
    }
}

/// Cada cuánto, como mucho, se vuelve a pedir la misma franja porque el área de
/// trabajo aún no la deja fuera (ver `needs_setpos`).
const SETPOS_RETRY: Duration = Duration::from_secs(2);

fn data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    }
}

/// La franja que se reserva: `height` píxeles en el borde inferior de `monitor`,
/// o en el superior con `top`.
pub fn strip(monitor: RECT, height: i32, top: bool) -> RECT {
    if top {
        RECT {
            bottom: monitor.top + height,
            ..monitor
        }
    } else {
        RECT {
            top: monitor.bottom - height,
            ..monitor
        }
    }
}

impl AppBar {
    /// Registra `hwnd` como barra de aplicación; Windows le avisa con `callback`.
    pub fn register(hwnd: HWND, callback: u32) -> Option<Self> {
        let mut data = data(hwnd);
        data.uCallbackMessage = callback;
        let registered = unsafe { SHAppBarMessage(ABM_NEW, &mut data) } != 0;
        registered.then_some(Self {
            hwnd,
            placed: Cell::new(None),
            spot: Cell::new(None),
            backoff: Cell::new(Backoff::default()),
        })
    }

    /// Reserva `height` píxeles en el borde inferior de `monitor`, o en el
    /// superior con `top`.
    pub fn place(&self, monitor: RECT, height: i32, top: bool) {
        self.spot.set(Some((monitor, top)));
        let mut data = data(self.hwnd);
        data.uEdge = if top { ABE_TOP } else { ABE_BOTTOM };
        data.rc = strip(monitor, height, top);
        unsafe {
            SHAppBarMessage(ABM_QUERYPOS, &mut data);
            // Windows puede mover el borde si otra barra ya ocupa el sitio.
            if top {
                data.rc.bottom = data.rc.top + height;
            } else {
                data.rc.top = data.rc.bottom - height;
            }
            // Cada `ABM_SETPOS` hace que Windows avise con `ABN_POSCHANGED` a las demás
            // barras, y al recibirlo se vuelve a llamar aquí. Si la franja no cambió y el
            // área de trabajo ya la deja fuera, no se vuelve a pedir: los avisos entre el
            // dock, la barra superior y la barra nativa se rebotarían sin fin.
            let missing = work_area_missing(monitor, data.rc, top);
            if !needs_setpos(self.placed.get(), data.rc, missing, Instant::now()) {
                return;
            }
            data.lParam = LPARAM(0);
            SHAppBarMessage(ABM_SETPOS, &mut data);
        }
        self.placed.set(Some((data.rc, Instant::now())));
        refit_maximized();
    }

    /// Si el área de trabajo ya no deja fuera la franja, la pone a mano.
    ///
    /// Explorer apunta la franja (`ABM_SETPOS`), pero en algunas versiones de
    /// Windows 11 no vuelve a calcular el área de trabajo con ella: pasa al
    /// arrancar, cuando el ocultar automático de su barra la recalcula sin las
    /// barras de los demás, y pedírsela otra vez no cambia nada. Las ventanas
    /// maximizadas quedarían debajo de la barra.
    ///
    /// Se llama cada segundo desde el temporizador, nunca al recibir un aviso de
    /// Explorer: forzarla en cada `ABN_POSCHANGED` hacía un bucle con él, con su
    /// barra apareciendo y desapareciendo. Además, como mucho una vez cada
    /// `SETPOS_RETRY` y `FORCE_MAX` veces por `FORCE_WINDOW` (ver `Backoff`).
    pub fn keep(&self) {
        let (Some((strip, _)), Some((monitor, top))) = (self.placed.get(), self.spot.get()) else {
            return;
        };
        let Some(current) = work_area(monitor) else {
            return;
        };
        let Some(work) = missing_reservation(current, strip, top) else {
            return;
        };
        let mut backoff = self.backoff.get();
        let allowed = backoff.allow(Instant::now());
        self.backoff.set(backoff);
        if allowed {
            set_work_area(work);
        }
    }
}

/// Si hay que pedir la franja `wanted`: si es otra que la última pedida, o si el
/// área de trabajo aún no la deja fuera (`missing`: Explorer la olvidó, p. ej. al
/// cambiar el ocultar automático de su barra), como mucho una vez cada
/// `SETPOS_RETRY`.
///
/// Aquí no se fuerza el área de trabajo a mano (`SPI_SETWORKAREA`): esto se llama
/// con cada `ABN_POSCHANGED`, y Explorer la volvía a calcular sin la franja y
/// avisaba otra vez, sin fin. Eso lo hace `AppBar::keep`, con límite.
fn needs_setpos(
    placed: Option<(RECT, Instant)>,
    wanted: RECT,
    missing: bool,
    now: Instant,
) -> bool {
    match placed {
        Some((rect, at)) if rect == wanted => missing && now.duration_since(at) >= SETPOS_RETRY,
        _ => true,
    }
}

/// Dónde debería estar una ventana maximizada en el área de trabajo `work`, si está
/// en otro sitio. Windows la maximiza un poco más grande que el área, por el grosor
/// de su borde, que se mide en el lado izquierdo (las barras solo cambian el de
/// arriba o el de abajo). Solo se mueve si ocupa el ancho del área (está
/// maximizada en este monitor) y no coincide arriba o abajo.
pub fn maximized_rect(window: RECT, work: RECT) -> Option<RECT> {
    let border = work.left - window.left;
    if !(0..=32).contains(&border) {
        return None;
    }
    let expected = RECT {
        left: work.left - border,
        top: work.top - border,
        right: work.right + border,
        bottom: work.bottom + border,
    };
    let near = |a: i32, b: i32| (a - b).abs() <= 1;
    if !near(window.right, expected.right) {
        return None;
    }
    let fits = near(window.top, expected.top) && near(window.bottom, expected.bottom);
    (!fits).then_some(expected)
}

/// Windows no siempre recoloca las ventanas que ya estaban maximizadas cuando una
/// barra reserva su franja (pasa al abrir GlassBar con ventanas abiertas): se
/// quedarían debajo de la barra hasta volver a pulsarlas. Se ajustan a mano al área
/// de trabajo de su monitor. Se llama al pedir la franja y otra vez cuando Windows
/// avisa de que cambió el área de trabajo (`SPI_SETWORKAREA`): al pedirla, Explorer
/// aún puede no haberla actualizado.
pub fn refit_maximized() {
    use windows::core::BOOL;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, IsZoomed,
        SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    };
    unsafe extern "system" fn visit(hwnd: HWND, _: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() || !IsZoomed(hwnd).as_bool() {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return true.into();
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return true.into();
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return true.into();
        }
        if let Some(fit) = maximized_rect(rect, info.rcWork) {
            let _ = SetWindowPos(
                hwnd,
                None,
                fit.left,
                fit.top,
                fit.right - fit.left,
                fit.bottom - fit.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(0));
    }
}

/// El área de trabajo que hace falta para que `strip` quede fuera, o `None` si
/// `work` ya la deja fuera.
pub fn missing_reservation(work: RECT, strip: RECT, top: bool) -> Option<RECT> {
    if top {
        (work.top < strip.bottom).then_some(RECT {
            top: strip.bottom,
            ..work
        })
    } else {
        (work.bottom > strip.top).then_some(RECT {
            bottom: strip.top,
            ..work
        })
    }
}

/// Si el área de trabajo del monitor de `monitor` aún no deja fuera `strip`.
fn work_area_missing(monitor: RECT, strip: RECT, top: bool) -> bool {
    work_area(monitor).is_some_and(|work| missing_reservation(work, strip, top).is_some())
}

/// El área de trabajo del monitor `monitor`.
fn work_area(monitor: RECT) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    unsafe {
        let handle = MonitorFromRect(&monitor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(handle, &mut info)
            .as_bool()
            .then_some(info.rcWork)
    }
}

/// Pone a mano el área de trabajo de su monitor. Windows avisa a todos
/// (`WM_SETTINGCHANGE`) y GlassBar recoloca entonces las ventanas maximizadas.
fn set_work_area(mut work: RECT) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPIF_SENDCHANGE, SPI_SETWORKAREA,
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut _),
            SPIF_SENDCHANGE,
        );
    }
}

/// El área de trabajo sin la franja `strip` de `monitor`, si aún la deja fuera.
/// Al quitar la barra, Explorer no siempre la vuelve a calcular: quedaría un hueco
/// donde estaba.
pub fn released_work_area(work: RECT, strip: RECT, monitor: RECT, top: bool) -> Option<RECT> {
    if top {
        (work.top == strip.bottom && work.top > monitor.top).then_some(RECT {
            top: monitor.top,
            ..work
        })
    } else {
        (work.bottom == strip.top && work.bottom < monitor.bottom).then_some(RECT {
            bottom: monitor.bottom,
            ..work
        })
    }
}

impl Drop for AppBar {
    fn drop(&mut self) {
        let mut data = data(self.hwnd);
        unsafe {
            SHAppBarMessage(ABM_REMOVE, &mut data);
        }
        if let (Some((strip, _)), Some((monitor, top))) = (self.placed.get(), self.spot.get()) {
            if let Some(work) =
                work_area(monitor).and_then(|w| released_work_area(w, strip, monitor, top))
            {
                set_work_area(work);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn the_same_strip_is_not_asked_for_twice() {
        let strip = rect(0, 1010, 1920, 1080);
        let at = Instant::now();
        assert!(needs_setpos(None, strip, false, at));
        assert!(!needs_setpos(Some((strip, at)), strip, false, at));
        assert!(needs_setpos(
            Some((rect(0, 1020, 1920, 1080), at)),
            strip,
            false,
            at
        ));
    }

    #[test]
    fn a_forgotten_strip_is_asked_for_again_but_not_right_away() {
        let strip = rect(0, 0, 1920, 35);
        let at = Instant::now();
        assert!(!needs_setpos(Some((strip, at)), strip, true, at));
        assert!(!needs_setpos(
            Some((strip, at)),
            strip,
            true,
            at + Duration::from_millis(500)
        ));
        assert!(needs_setpos(
            Some((strip, at)),
            strip,
            true,
            at + SETPOS_RETRY
        ));
        assert!(!needs_setpos(
            Some((strip, at)),
            strip,
            false,
            at + SETPOS_RETRY
        ));
    }

    #[test]
    fn the_strip_is_the_bottom_of_the_monitor() {
        let monitor = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let rc = strip(monitor, 70, false);
        assert_eq!(
            (rc.left, rc.top, rc.right, rc.bottom),
            (-1920, 1010, 0, 1080)
        );
        let rc = strip(monitor, 28, true);
        assert_eq!((rc.left, rc.top, rc.right, rc.bottom), (-1920, 0, 0, 28));
    }

    #[test]
    fn the_work_area_leaves_the_strip_out() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let monitor = rect(0, 0, 1920, 1080);
        let top = strip(monitor, 28, true);
        let fixed = missing_reservation(monitor, top, true).unwrap();
        assert_eq!((fixed.top, fixed.bottom), (28, 1080));
        assert!(missing_reservation(fixed, top, true).is_none());
        let bottom = strip(monitor, 70, false);
        let fixed = missing_reservation(rect(0, 28, 1920, 1080), bottom, false).unwrap();
        assert_eq!((fixed.top, fixed.bottom), (28, 1010));
    }

    #[test]
    fn the_work_area_is_forced_a_few_times_and_then_left_alone() {
        let start = Instant::now();
        let mut backoff = Backoff::default();
        assert!(backoff.allow(start));
        // No dos veces seguidas.
        assert!(!backoff.allow(start + Duration::from_millis(500)));
        assert!(backoff.allow(start + SETPOS_RETRY));
        assert!(backoff.allow(start + SETPOS_RETRY * 2));
        // A la cuarta en un minuto, Explorer se la está quitando: se para.
        let fourth = start + SETPOS_RETRY * 3;
        assert!(!backoff.allow(fourth));
        assert!(!backoff.allow(fourth + Duration::from_secs(60)));
        // Pasada la pausa, se vuelve a intentar.
        assert!(backoff.allow(fourth + FORCE_PAUSE));
        // Si Explorer la conserva, con el tiempo se puede volver a forzar.
        let mut calm = Backoff::default();
        for minute in 0..5 {
            assert!(calm.allow(start + FORCE_WINDOW * minute));
        }
    }

    #[test]
    fn closing_gives_the_strip_back() {
        let monitor = rect(0, 0, 1920, 1080);
        let top = strip(monitor, 28, true);
        assert_eq!(
            released_work_area(rect(0, 28, 1920, 1080), top, monitor, true),
            Some(monitor)
        );
        // Explorer ya la devolvió, u otra barra ocupa más: no se toca.
        assert_eq!(released_work_area(monitor, top, monitor, true), None);
        assert_eq!(
            released_work_area(rect(0, 40, 1920, 1080), top, monitor, true),
            None
        );
        let bottom = strip(monitor, 70, false);
        assert_eq!(
            released_work_area(rect(0, 28, 1920, 1010), bottom, monitor, false),
            Some(rect(0, 28, 1920, 1080))
        );
    }

    #[test]
    fn maximized_windows_under_the_bar_move_into_the_work_area() {
        // Barra superior de 28 px: el área de trabajo empieza en 28.
        let work = rect(0, 28, 1920, 1080);
        // Maximizada antes de la barra, con su borde de 8 px.
        let under = rect(-8, -8, 1928, 1088);
        assert_eq!(maximized_rect(under, work), Some(rect(-8, 20, 1928, 1088)));
        // Ya en su sitio, o sin borde y en su sitio: nada que hacer.
        assert_eq!(maximized_rect(rect(-8, 20, 1928, 1088), work), None);
        assert_eq!(maximized_rect(rect(0, 28, 1920, 1080), work), None);
        // Sin la barra (el área vuelve a ser toda la pantalla), crece de nuevo.
        let full = rect(0, 0, 1920, 1080);
        assert_eq!(
            maximized_rect(rect(-8, 20, 1928, 1088), full),
            Some(rect(-8, -8, 1928, 1088))
        );
        // No ocupa el ancho del área: no se toca.
        assert_eq!(maximized_rect(rect(-8, -8, 1000, 1088), work), None);
    }
}
