//! Actualizaciones desde las versiones publicadas en GitHub: mira si hay una más
//! nueva que la instalada y, con un clic, descarga su instalador, comprueba su suma
//! SHA-256 y lo ejecuta en silencio. Usa WinHTTP y la criptografía de Windows, sin
//! dependencias propias. Solo se pide la lista de sumas de la última versión
//! publicada: no se envía ningún dato del equipo ni del uso.
//!
//! No se usa la API de GitHub: sin autenticar admite 60 peticiones por hora y por
//! IP, que se agotan con facilidad en redes compartidas (y entonces responde 403).
//! Las descargas de `releases/latest/download/` no tienen ese límite.
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

/// Repositorio donde se publican las versiones.
const REPOSITORY: &str = "UtilityForCoders/GlassBar";
/// Cada cuánto se vuelve a mirar, además de al arrancar.
pub const CHECK_EVERY_MS: u32 = 6 * 60 * 60 * 1000;
/// Cuánto se espera, como mucho, a cada paso de una descarga (resolver, conectar,
/// enviar y cada trozo de la respuesta).
const TIMEOUT_MS: i32 = 20_000;

/// Versión X.Y.Z; el sufijo de las preliminares (`-beta.1`) no cuenta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64, u64, u64);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches('v');
        let core = text.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
        let version = Version(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
    /// La de este ejecutable.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version(0, 0, 0))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Una versión publicada con su instalador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    installer: String,
    /// Suma SHA-256 esperada del instalador, en hexadecimal.
    sum: String,
}

/// Nombre del instalador de `version`, como lo publica `release.yml`.
fn installer_name(version: Version) -> String {
    format!("glassbar-setup-{version}-x64.exe")
}

/// La versión y la suma del instalador que lista un SHA256SUMS.txt
/// (`<suma>  <archivo>` por línea).
fn parse_sums(sums: &str) -> Option<(Version, String)> {
    sums.lines().find_map(|line| {
        let (sum, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*');
        let version = file
            .strip_prefix("glassbar-setup-")?
            .strip_suffix("-x64.exe")
            .and_then(Version::parse)?;
        (sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| (version, sum.to_ascii_lowercase()))
    })
}

/// La última versión publicada, si es más nueva que esta. Bloquea mientras
/// pregunta: se llama desde un hilo aparte.
pub fn newer() -> Result<Option<Release>, String> {
    let release = latest()?;
    Ok((release.version > Version::current()).then_some(release))
}

/// La última versión publicada (GitHub excluye borradores y preliminares).
pub fn latest() -> Result<Release, String> {
    let url = format!("https://github.com/{REPOSITORY}/releases/latest/download/SHA256SUMS.txt");
    let sums = String::from_utf8_lossy(&get(&url)?).into_owned();
    let (version, sum) = parse_sums(&sums).ok_or("la versión publicada no trae instalador")?;
    Ok(Release {
        version,
        installer: format!(
            "https://github.com/{REPOSITORY}/releases/download/v{version}/{}",
            installer_name(version)
        ),
        sum,
    })
}

/// Descarga el instalador de `release` y comprueba su suma. Devuelve dónde quedó.
pub fn download(release: &Release) -> Result<PathBuf, String> {
    let name = installer_name(release.version);
    let installer = get(&release.installer)?;
    if sha256_hex(&installer)? != release.sum {
        return Err("el instalador descargado no coincide con su suma SHA-256".into());
    }
    let folder = std::env::temp_dir().join("GlassBar");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join(name);
    std::fs::write(&path, installer).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Ejecuta el instalador en silencio. Cierra GlassBar si sigue abierto y lo vuelve
/// a abrir al terminar (ver `installer/glassbar.iss`).
pub fn install(installer: &Path) -> Result<(), String> {
    std::process::Command::new(installer)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// SHA-256 en hexadecimal, con la criptografía de Windows.
fn sha256_hex(data: &[u8]) -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut digest = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut digest) };
    if status.is_err() {
        return Err("no se pudo calcular la suma SHA-256".into());
    }
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Cierra un identificador de WinHTTP al salir de su ámbito.
struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// GET por HTTPS. WinHTTP sigue las redirecciones (las descargas de GitHub pasan
/// a su almacén de archivos) y usa el proxy del sistema.
fn get(url: &str) -> Result<Vec<u8>, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or("solo se descarga por HTTPS")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let agent = HSTRING::from(format!("GlassBar/{}", env!("CARGO_PKG_VERSION")));
    unsafe {
        let session = Handle(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err("no se pudo abrir la conexión".into());
        }
        // Sin límite, resolver el nombre puede esperar para siempre (red que no
        // responde, portal cautivo) y el botón se quedaría en "Buscando…".
        let _ = WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS);
        let connection = Handle(WinHttpConnect(
            session.0,
            &HSTRING::from(host),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connection.0.is_null() {
            return Err(format!("no se pudo conectar con {host}"));
        }
        let request = Handle(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err("no se pudo preparar la petición".into());
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .and_then(|_| WinHttpReceiveResponse(request.0, std::ptr::null_mut()))
            .map_err(|e| format!("sin respuesta de {host}: {}", e.message()))?;
        let mut status = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut _),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(|e| e.message())?;
        if status != 200 {
            return Err(format!("{host} respondió {status}"));
        }
        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("descarga interrumpida: {}", e.message()))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(Version::parse("v0.2.0"), Some(Version(0, 2, 0)));
        assert_eq!(Version::parse("1.10.3-beta.1"), Some(Version(1, 10, 3)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("vX"), None);
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_installer_is_found_in_the_sums() {
        let sum = "A".repeat(64);
        let sums = format!(
            "{}  glassbar-0.3.0-x64.exe
{sum} *glassbar-setup-0.3.0-x64.exe
",
            "b".repeat(64)
        );
        assert_eq!(parse_sums(&sums), Some((Version(0, 3, 0), "a".repeat(64))));
        // Sin instalador, o con una suma que no lo es, no sirve.
        assert_eq!(parse_sums(&format!("{sum}  glassbar-0.3.0-x64.exe")), None);
        assert_eq!(parse_sums("abc *glassbar-setup-0.3.0-x64.exe"), None);
        assert_eq!(parse_sums(""), None);
    }

    #[test]
    fn sha256_matches_the_known_value() {
        assert_eq!(
            sha256_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
