//! La imagen propia de cada aviso: el icono de la web en los de Chrome o Edge, el
//! de la app del móvil en los de Enlace Móvil...
//!
//! UI Automation no da la imagen del aviso, solo su texto. Windows guarda cada aviso
//! (su XML, con la ruta de sus imágenes) en `wpndatabase.db`, una base SQLite que se
//! lee con la `winsqlite3.dll` del propio Windows. La imagen que hace de icono es la
//! de `placement="appLogoOverride"`.
//!
//! Chrome borra el archivo de la imagen poco después de enseñar el aviso, así que hay
//! que leerla en cuanto llega.
use crate::notifications::{clean, Toast};
use std::ffi::c_void;
use tiny_skia::Pixmap;

/// Cuántos avisos recientes se miran para encontrar el que se enseña.
const RECENT: usize = 40;
/// Lado máximo con que se guarda la imagen: la tarjeta la dibuja a 32 px por escala.
const MAX_SIDE: u32 = 128;
/// Radio de las esquinas, respecto al lado: el mismo que el de los iconos sin imagen.
const CORNER: f32 = 0.24;

/// La imagen propia del aviso `toast` y un nombre que la distingue (el mismo para la
/// misma imagen), si Windows guarda una que se pueda leer.
pub fn find(toast: &Toast) -> Option<(String, Pixmap)> {
    let payloads = recent_payloads()?;
    let logo = payloads.iter().find_map(|xml| matching_logo(xml, toast))?;
    let picture = crate::icons::load_picture(&logo.path)?;
    let mut picture = if picture.width().max(picture.height()) > MAX_SIDE {
        crate::apps::downscale(&picture, MAX_SIDE)
    } else {
        picture
    };
    // Las fotos (el avatar de un chat) son cuadradas: se redondean como los demás
    // iconos, o en círculo si el aviso lo pide.
    let side = picture.width().min(picture.height()) as f32;
    let radius = if logo.circle {
        side / 2.0
    } else {
        side * CORNER
    };
    round_corners(&mut picture, radius);
    Some((name_of(&picture), picture))
}

/// La imagen-icono de un aviso.
#[derive(Debug, PartialEq, Eq)]
struct Logo {
    path: String,
    /// Se enseña en círculo (`hint-crop="circle"`).
    circle: bool,
}

/// Deja transparentes las esquinas de la imagen, fuera de un arco de `radius`
/// píxeles, con el borde suavizado.
fn round_corners(picture: &mut Pixmap, radius: f32) {
    let (w, h) = (picture.width() as usize, picture.height() as usize);
    if radius <= 0.0 {
        return;
    }
    let data = picture.data_mut();
    for y in 0..h {
        for x in 0..w {
            // Distancia al centro del arco de la esquina más cercana (0 fuera de ellas).
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = (radius - px).max(px - (w as f32 - radius)).max(0.0);
            let dy = (radius - py).max(py - (h as f32 - radius)).max(0.0);
            if dx == 0.0 || dy == 0.0 {
                continue;
            }
            let coverage = (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if coverage >= 1.0 {
                continue;
            }
            // Premultiplicado: se escalan los cuatro canales.
            let at = (y * w + x) * 4;
            for c in &mut data[at..at + 4] {
                *c = (*c as f32 * coverage).round() as u8;
            }
        }
    }
}

/// Nombre de una imagen por su contenido: las de una misma web comparten icono.
fn name_of(picture: &Pixmap) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (picture.width(), picture.height()).hash(&mut hasher);
    picture.data().hash(&mut hasher);
    format!("\u{2}{:016x}", hasher.finish())
}

/// La imagen-icono del aviso `xml`, si es el que enseña `toast`.
fn matching_logo(xml: &str, toast: &Toast) -> Option<Logo> {
    let title = clean(&toast.title);
    if title.is_empty() {
        return None;
    }
    let texts: Vec<String> = texts(xml).iter().map(|t| clean(t)).collect();
    let at = texts.iter().position(|t| *t == title)?;
    // El texto que sigue al título empieza el cuerpo.
    let body = clean(&toast.body);
    let follows = texts
        .iter()
        .skip(at + 1)
        .find(|t| !t.is_empty())
        .is_none_or(|t| body.is_empty() || body.starts_with(t.as_str()) || t == &body);
    if !follows {
        return None;
    }
    logo(xml)
}

/// El contenido de cada `<text>`, en orden.
fn texts(xml: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<text") {
        rest = &rest[start + "<text".len()..];
        // `<textBox>` y similares no son texto del aviso.
        if !rest.starts_with([' ', '>', '\t', '\n', '\r', '/']) {
            continue;
        }
        let Some(close) = rest.find('>') else {
            break;
        };
        if rest[..close].ends_with('/') {
            rest = &rest[close + 1..];
            continue;
        }
        rest = &rest[close + 1..];
        let Some(end) = rest.find("</text>") else {
            break;
        };
        result.push(unescape(&rest[..end]));
        rest = &rest[end..];
    }
    result
}

/// La imagen con `placement="appLogoOverride"`, si es un archivo local. En las
/// plantillas antiguas con imagen (`ToastImageAndText01` a `04`, las que usan
/// Firefox y Zen), la imagen sin `placement` es la del icono (la de la web); en
/// `ToastGeneric` sería una imagen dentro del aviso y no cuenta.
fn logo(xml: &str) -> Option<Logo> {
    let legacy = legacy_image_template(xml);
    let mut rest = xml;
    while let Some(start) = rest.find("<image") {
        rest = &rest[start + "<image".len()..];
        let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
        let placement = attribute(tag, "placement");
        let is_logo = match placement.as_deref() {
            Some("appLogoOverride") => true,
            None => legacy,
            Some(_) => false,
        };
        if !is_logo {
            continue;
        }
        let path = attribute(tag, "src").and_then(|src| local_path(&src))?;
        let circle = attribute(tag, "hint-crop").as_deref() == Some("circle");
        return Some(Logo { path, circle });
    }
    None
}

/// El aviso usa una plantilla antigua con imagen (`ToastImageAndText0x`).
fn legacy_image_template(xml: &str) -> bool {
    let Some(start) = xml.find("<binding") else {
        return false;
    };
    let rest = &xml[start + "<binding".len()..];
    let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
    attribute(tag, "template").is_some_and(|t| t.starts_with("ToastImageAndText"))
}

/// El valor del atributo `name` de una etiqueta.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        let at = rest.find(name)?;
        let before = rest[..at].chars().last();
        rest = &rest[at + name.len()..];
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|q| *q == '"' || *q == '\'')?;
        let value = &value[1..];
        let end = value.find(quote)?;
        return Some(unescape(&value[..end]));
    }
}

/// Ruta de archivo de un `src`: una ruta tal cual o un `file:///`. Los recursos de
/// un paquete (`ms-appx:`) y las direcciones web no valen.
fn local_path(src: &str) -> Option<String> {
    let path = match src.get(..8) {
        Some(scheme) if scheme.eq_ignore_ascii_case("file:///") => percent_decode(&src[8..]),
        _ => src.to_string(),
    };
    let bytes = path.as_bytes();
    let absolute = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    (absolute || path.starts_with(r"\\")).then_some(path)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Deshace las entidades de XML (`&amp;`, `&#233;`...).
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// --- Base de datos de avisos -----------------------------------------------------

type Open = unsafe extern "system" fn(*const u8, *mut *mut c_void, i32, *const u8) -> i32;
type Prepare =
    unsafe extern "system" fn(*mut c_void, *const u8, i32, *mut *mut c_void, *mut *const u8) -> i32;
type Step = unsafe extern "system" fn(*mut c_void) -> i32;
type Blob = unsafe extern "system" fn(*mut c_void, i32) -> *const c_void;
type Bytes = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type Handle = unsafe extern "system" fn(*mut c_void) -> i32;
type Busy = unsafe extern "system" fn(*mut c_void, i32) -> i32;

const SQLITE_OK: i32 = 0;
const SQLITE_ROW: i32 = 100;
const SQLITE_OPEN_READONLY: i32 = 0x1;

/// Las funciones de `winsqlite3.dll` que hacen falta.
struct Sqlite {
    open: Open,
    prepare: Prepare,
    step: Step,
    blob: Blob,
    bytes: Bytes,
    finalize: Handle,
    close: Handle,
    busy: Busy,
}

impl Sqlite {
    fn load() -> Option<Self> {
        use windows::core::{s, w};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        unsafe {
            // Se queda cargada: se usa en cada aviso nuevo.
            let module = LoadLibraryW(w!("winsqlite3.dll")).ok()?;
            macro_rules! get {
                ($name:expr, $type:ty) => {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $type>(
                        GetProcAddress(module, $name)?,
                    )
                };
            }
            Some(Self {
                open: get!(s!("sqlite3_open_v2"), Open),
                prepare: get!(s!("sqlite3_prepare_v2"), Prepare),
                step: get!(s!("sqlite3_step"), Step),
                blob: get!(s!("sqlite3_column_blob"), Blob),
                bytes: get!(s!("sqlite3_column_bytes"), Bytes),
                finalize: get!(s!("sqlite3_finalize"), Handle),
                close: get!(s!("sqlite3_close"), Handle),
                busy: get!(s!("sqlite3_busy_timeout"), Busy),
            })
        }
    }
}

/// Dónde guarda Windows los avisos del usuario.
fn database(local_app_data: &str) -> String {
    format!(r"{local_app_data}\Microsoft\Windows\Notifications\wpndatabase.db")
}

static SQLITE: std::sync::OnceLock<Option<Sqlite>> = std::sync::OnceLock::new();

/// El XML de los últimos avisos que guardó Windows, del más nuevo al más viejo.
fn recent_payloads() -> Option<Vec<String>> {
    let sqlite = SQLITE.get_or_init(Sqlite::load).as_ref()?;
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let path = database(&local);
    if !std::path::Path::new(&path).is_file() {
        return None;
    }
    let path = std::ffi::CString::new(path).ok()?;
    let sql = format!(
        "SELECT Payload FROM Notification WHERE Type = 'toast' \
         ORDER BY ArrivalTime DESC LIMIT {RECENT}\0"
    );
    let mut payloads = Vec::new();
    unsafe {
        let mut db = std::ptr::null_mut();
        let opened = (sqlite.open)(
            path.as_ptr().cast(),
            &mut db,
            SQLITE_OPEN_READONLY,
            std::ptr::null(),
        );
        if opened != SQLITE_OK {
            if !db.is_null() {
                (sqlite.close)(db);
            }
            return None;
        }
        // Windows escribe en ella a la vez: se espera un poco si está ocupada.
        (sqlite.busy)(db, 200);
        let mut statement = std::ptr::null_mut();
        if (sqlite.prepare)(db, sql.as_ptr(), -1, &mut statement, std::ptr::null_mut()) == SQLITE_OK
        {
            while (sqlite.step)(statement) == SQLITE_ROW {
                let data = (sqlite.blob)(statement, 0);
                let len = (sqlite.bytes)(statement, 0);
                if data.is_null() || len <= 0 {
                    continue;
                }
                let bytes = std::slice::from_raw_parts(data.cast::<u8>(), len as usize);
                payloads.push(String::from_utf8_lossy(bytes).into_owned());
            }
            (sqlite.finalize)(statement);
        }
        (sqlite.close)(db);
    }
    Some(payloads)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: &str = r#"<toast launch="0|1"><visual><binding template="ToastGeneric">
   <text>Nueva cita: Ana P&amp;rez</text>
   <text>Consulta · 10:00</text>
   <text placement="attribution">dermicapro.example.com</text>
   <image placement="appLogoOverride" src="C:\Users\u\Chrome\Notification Resources\a.tmp" hint-crop="none"/>
  </binding></visual></toast>"#;

    const PHONE: &str = r#"<toast><visual><binding template="ToastGeneric"><image id="1" src="file:///C:\Users\u\app_icons\app_icon_com.instagram.android_1.png" placement="appLogoOverride" hint-crop="square"/><text id="1">Instagram</text><text id="2">Team</text><text id="3">Joel envió una foto.</text></binding></visual></toast>"#;

    const FIREFOX: &str = r#"<toast launch="program&#xA;firefox"><visual><binding template="ToastImageAndText04"><image id="1" src="file:///C:/Users/u/AppData/Local/Temp/notificationimages/b2c3.png"/><text id="1">Pedido listo</text><text id="2">Tu pedido 1234 ya se puede recoger.</text><text id="3" placement="attribution">via tienda.example.com</text></binding></visual></toast>"#;

    const HERO: &str = r#"<toast><visual><binding template="ToastGeneric"><text>Foto nueva</text><text>Mira esto</text><image src="C:\Users\u\foto.png"/></binding></visual></toast>"#;

    fn toast(sender: &str, title: &str, body: &str) -> Toast {
        Toast {
            sender: sender.into(),
            title: title.into(),
            body: body.into(),
            ..Toast::default()
        }
    }

    #[test]
    fn reads_the_texts_and_the_logo_of_a_toast() {
        assert_eq!(
            texts(CHROME),
            [
                "Nueva cita: Ana P&rez",
                "Consulta · 10:00",
                "dermicapro.example.com"
            ]
        );
        assert_eq!(
            logo(CHROME),
            Some(Logo {
                path: r"C:\Users\u\Chrome\Notification Resources\a.tmp".into(),
                circle: false,
            })
        );
        let phone = logo(PHONE).unwrap();
        assert_eq!(
            phone.path,
            r"C:\Users\u\app_icons\app_icon_com.instagram.android_1.png"
        );
        assert!(!phone.circle);
        let contact = PHONE.replace(r#"hint-crop="square""#, r#"hint-crop="circle""#);
        assert!(logo(&contact).unwrap().circle);
    }

    #[test]
    fn only_the_toast_on_screen_gives_its_logo() {
        let shown = toast("Google Chrome", "Nueva cita: Ana P&rez", "Consulta · 10:00");
        assert!(matching_logo(CHROME, &shown).is_some());
        let other = toast("Google Chrome", "Nueva cita: Ana P&rez", "Control · 11:00");
        assert!(matching_logo(CHROME, &other).is_none());
        let phone = toast("Instagram", "Team", "Joel envió una foto.");
        assert!(matching_logo(PHONE, &phone).is_some());
        assert!(matching_logo(PHONE, &toast("Instagram", "Otro", "")).is_none());
    }

    #[test]
    fn firefox_toasts_give_the_site_icon() {
        // Firefox y Zen usan la plantilla antigua: su única imagen es el icono.
        assert_eq!(
            logo(FIREFOX),
            Some(Logo {
                path: "C:/Users/u/AppData/Local/Temp/notificationimages/b2c3.png".into(),
                circle: false,
            })
        );
        let shown = toast(
            "Zen Browser",
            "Pedido listo",
            "Tu pedido 1234 ya se puede recoger.",
        );
        assert!(matching_logo(FIREFOX, &shown).is_some());
        // En `ToastGeneric`, una imagen sin `placement` va dentro del aviso.
        assert_eq!(logo(HERO), None);
    }

    #[test]
    fn package_resources_and_web_images_are_not_files() {
        assert_eq!(local_path("ms-appx:///Assets/Toasts/Contact.png"), None);
        assert_eq!(local_path("https://example.com/a.png"), None);
        assert_eq!(
            local_path("file:///C%3A%5CUsers%5Ca%20b.png").as_deref(),
            Some(r"C:\Users\a b.png")
        );
    }

    #[test]
    fn square_pictures_lose_their_corners() {
        let mut picture = Pixmap::new(40, 40).unwrap();
        picture.fill(tiny_skia::Color::WHITE);
        round_corners(&mut picture, 10.0);
        let alpha = |x: usize, y: usize| picture.data()[(y * 40 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(39, 39), 0);
        assert_eq!(alpha(20, 0), 255);
        assert_eq!(alpha(20, 20), 255);
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(
            unescape("a &amp; b &#233; &#x41; &bad c"),
            "a & b é A &bad c"
        );
    }

    #[test]
    fn the_notification_database_can_be_read() {
        // Solo donde Windows ya guardó avisos (no en un equipo de CI recién creado).
        let Ok(local) = std::env::var("LOCALAPPDATA") else {
            return;
        };
        if std::path::Path::new(&database(&local)).is_file() {
            assert!(recent_payloads().is_some());
        }
    }
}
