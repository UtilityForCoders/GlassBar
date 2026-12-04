//! Lo que suena ahora (la sesión multimedia actual de Windows) y sus controles:
//! los mismos que muestra el panel del volumen de Windows 11.
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};

/// La canción (o el vídeo) de la sesión actual.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub title: String,
    /// Artista; vacío si la app no lo da.
    pub artist: String,
    /// Nombre de la app que la reproduce, sacado de su identificador.
    pub app: String,
    pub playing: bool,
    pub can_previous: bool,
    pub can_next: bool,
}

/// Botones de los controles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Previous,
    PlayPause,
    Next,
}

impl Button {
    pub const ALL: [Button; 3] = [Button::Previous, Button::PlayPause, Button::Next];
}

fn session() -> Option<Session> {
    let manager = Manager::RequestAsync().ok()?.join().ok()?;
    manager.GetCurrentSession().ok()
}

/// La sesión actual, si hay una con título.
pub fn read() -> Option<Media> {
    let session = session()?;
    let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = properties.Title().ok()?.to_string();
    if title.trim().is_empty() {
        return None;
    }
    let artist = properties
        .Artist()
        .map(|a| a.to_string())
        .unwrap_or_default();
    let app = session
        .SourceAppUserModelId()
        .map(|id| app_name(&id.to_string()))
        .unwrap_or_default();
    let info = session.GetPlaybackInfo().ok()?;
    let playing = info.PlaybackStatus().ok() == Some(Status::Playing);
    let controls = info.Controls().ok();
    let enabled = |read: fn(
        &windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackControls,
    ) -> windows::core::Result<bool>| {
        controls.as_ref().and_then(|c| read(c).ok()).unwrap_or(true)
    };
    Some(Media {
        title,
        artist,
        app,
        playing,
        can_previous: enabled(|c| c.IsPreviousEnabled()),
        can_next: enabled(|c| c.IsNextEnabled()),
    })
}

/// Pulsa `button` en la sesión actual y espera a que la app lo atienda.
pub fn press(button: Button) {
    let Some(session) = session() else {
        return;
    };
    let operation = match button {
        Button::Previous => session.TrySkipPreviousAsync(),
        Button::PlayPause => session.TryTogglePlayPauseAsync(),
        Button::Next => session.TrySkipNextAsync(),
    };
    if let Ok(operation) = operation {
        let _ = operation.join();
    }
}

/// Nombre legible de la app a partir de su identificador: "Spotify.exe" o
/// "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" dan "Spotify".
pub fn app_name(id: &str) -> String {
    let name = id.rsplit('!').next().unwrap_or(id);
    let name = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let name = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name);
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::app_name;

    #[test]
    fn app_names_come_from_the_app_id() {
        assert_eq!(app_name("Spotify.exe"), "Spotify");
        assert_eq!(
            app_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "Spotify"
        );
        assert_eq!(app_name("chrome"), "Chrome");
        assert_eq!(app_name(r"C:\Apps\vlc.exe"), "Vlc");
        assert_eq!(app_name(""), "");
    }
}
