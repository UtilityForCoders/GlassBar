//! Buscador rápido al estilo de Spotlight de macOS: Alt+Espacio abre una barra
//! centrada en la parte alta de la pantalla; al escribir aparecen las apps que
//! coinciden (y el resultado de una operación, la Configuración, archivos y la
//! búsqueda web) y Enter abre la primera. Las apps que más se usan van delante.
use crate::apps::{fill_rounded, stroke_rounded, AppEntry};
use crate::catalog::search_key;
use crate::clock::{draw_icon, draw_text_on_baseline, fit_text, line_metrics, text_width};
use crate::extras::{Extra, Kind};
use crate::launcher::IconLoader;
use crate::textfield::TextField;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

pub const WIDTH: f32 = 680.0;
/// Alto del campo de búsqueda; sin resultados, el panel es solo esto.
pub const FIELD_H: f32 = 60.0;
const ROW_H: f32 = 44.0;
const LIST_PAD: f32 = 6.0;
const MAX_ROWS: usize = 8;
const MAX_APPS: usize = 6;
const RADIUS: f32 = 14.0;
const TEXT_X: f32 = 52.0;
const TEXT_W: f32 = WIDTH - TEXT_X - 20.0;
const FONT: f32 = 20.0;
const ROW_FONT: f32 = 14.0;
const DETAIL_FONT: f32 = 12.0;
const ICON: f32 = 28.0;
/// Pie con las teclas de cada acción, bajo los resultados: Ctrl+Enter ya existía
/// pero nadie lo veía.
const FOOTER_H: f32 = 30.0;
const FOOTER_FONT: f32 = 11.5;
/// Título de cada grupo de resultados (Apps, Configuración, Archivos…).
const SECTION_H: f32 = 24.0;
const SECTION_FONT: f32 = 11.0;
/// Sin texto, las apps más usadas como sugerencia: el panel nunca está vacío.
const SUGGESTIONS: usize = 5;
/// El catálogo (lento de leer) se reutiliza entre aperturas durante este tiempo.
const CATALOG_TTL: Duration = Duration::from_secs(120);
/// Lo que pesa haber abierto una app desde GlassBar hace poco frente a cada
/// apertura que cuenta Windows.
const HISTORY_BONUS: u64 = 10;

/// Un resultado: una app del catálogo u otro (operación, ajuste, archivo, web).
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    App(AppEntry),
    Extra(Extra),
}
impl Item {
    fn entry(&self) -> &AppEntry {
        match self {
            Item::App(entry) => entry,
            Item::Extra(extra) => &extra.entry,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Abre una app y la apunta en el historial (sube en las próximas búsquedas).
    Launch(AppEntry),
    /// Abre un archivo, un ajuste o la búsqueda web.
    Open(AppEntry),
    /// Copia el resultado de una operación.
    Copy(String),
    /// Ctrl+Enter: muestra la app o el archivo en el Explorador.
    Reveal(AppEntry),
}

/// Cómo coincide un nombre con lo escrito; cuanto menor, mejor.
fn tier(name: &str, query: &str) -> Option<u8> {
    let name = search_key(name);
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.' | '(' | ')'))
        .filter(|w| !w.is_empty())
        .collect();
    if name == query {
        return Some(0);
    }
    if name.starts_with(query) {
        return Some(1);
    }
    if words.iter().any(|w| w.starts_with(query)) {
        return Some(2);
    }
    // Iniciales: "vsc" encuentra "Visual Studio Code".
    if !query.contains(' ') && query.chars().count() >= 2 {
        let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
        if initials.starts_with(query) {
            return Some(3);
        }
    }
    // Todas las palabras, en cualquier orden y en cualquier sitio del nombre.
    if query.split_whitespace().all(|q| name.contains(q)) {
        return Some(4);
    }
    None
}

/// Índices de `apps` que coinciden con `query`, de mejor a peor: primero cómo
/// coinciden y, a igualdad, las más usadas (`score`).
pub fn rank(apps: &[AppEntry], query: &str, score: impl Fn(&AppEntry) -> u64) -> Vec<usize> {
    let query = search_key(query.trim());
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<_> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let tier = tier(&entry.name, &query)?;
            Some((
                tier,
                std::cmp::Reverse(score(entry)),
                search_key(&entry.name),
                i,
            ))
        })
        .collect();
    hits.sort();
    hits.into_iter().map(|(.., i)| i).collect()
}

/// Lista que se muestra: la operación, las apps, los ajustes y archivos, y la
/// búsqueda web siempre al final.
fn compose(apps: Vec<AppEntry>, extras: Vec<Extra>) -> Vec<Item> {
    let (web, extras): (Vec<_>, Vec<_>) = extras.into_iter().partition(|e| e.kind == Kind::Web);
    let (calc, others): (Vec<_>, Vec<_>) = extras.into_iter().partition(|e| e.kind == Kind::Calc);
    let mut items: Vec<Item> = calc.into_iter().map(Item::Extra).collect();
    items.extend(apps.into_iter().take(MAX_APPS).map(Item::App));
    items.extend(others.into_iter().map(Item::Extra));
    items.truncate(MAX_ROWS - web.len().min(1));
    items.extend(web.into_iter().take(1).map(Item::Extra));
    items
}

/// Lo que se lee del sistema para buscar: las apps, los archivos y el uso de
/// cada app. Leerlo tarda (el catálogo, sobre todo), así que se lee en otro hilo
/// y el panel se abre en el acto con lo de la vez anterior.
pub struct Catalog {
    apps: Vec<AppEntry>,
    files: Vec<AppEntry>,
    scores: HashMap<String, u64>,
    /// `apps` se acaba de leer (si no, es el catálogo anterior reutilizado).
    fresh: bool,
}
impl Catalog {
    /// Lee todo; con `apps`, reutiliza ese catálogo en vez de leerlo otra vez.
    pub fn load(pinned: &[AppEntry], apps: Option<Vec<AppEntry>>) -> Self {
        let fresh = apps.is_none();
        let apps = apps.unwrap_or_else(|| crate::catalog::installed(pinned));
        let scores = read_scores(&apps);
        let files = crate::catalog::searchable_files();
        Self {
            apps,
            files,
            scores,
            fresh,
        }
    }
}

/// Veces que Windows ha visto abrir cada app, más un extra si se abrió hace
/// poco desde GlassBar.
fn read_scores(apps: &[AppEntry]) -> HashMap<String, u64> {
    let usage = crate::usage::load();
    let history = crate::catalog::recent();
    apps.iter()
        .map(|entry| {
            let runs = entry
                .command
                .strip_prefix("shell:AppsFolder\\")
                .and_then(|name| usage.get(&name.to_lowercase()))
                .map_or(0, |u| u.runs as u64);
            let recent = history
                .iter()
                .any(|l| l.entry.command.eq_ignore_ascii_case(&entry.command));
            let bonus = if recent { HISTORY_BONUS } else { 0 };
            (entry.command.to_lowercase(), runs + bonus)
        })
        .collect()
}

pub struct SpotlightState {
    apps: Vec<AppEntry>,
    files: Vec<AppEntry>,
    /// Uso de cada app por su orden en minúsculas, para ordenar los resultados.
    scores: HashMap<String, u64>,
    pub query: TextField,
    results: Vec<Item>,
    /// Los resultados son las sugerencias del campo vacío, no una búsqueda.
    suggesting: bool,
    selected: usize,
    caret_on: bool,
    /// Desplazamiento del texto cuando no cabe, para que el cursor siempre se vea.
    offset: f32,
    icons: HashMap<String, Option<Pixmap>>,
    requested: std::collections::HashSet<String>,
    loader: Option<IconLoader>,
    /// Cuándo se leyó el catálogo de apps (nunca, hasta el primer `apply`).
    loaded: Option<Instant>,
}

impl SpotlightState {
    /// Vacío: no lee nada del sistema; los datos llegan con `apply`.
    pub fn new() -> Self {
        Self::with_apps(Vec::new())
    }
    fn with_apps(apps: Vec<AppEntry>) -> Self {
        Self {
            apps,
            files: Vec::new(),
            scores: HashMap::new(),
            query: TextField::default(),
            results: Vec::new(),
            suggesting: false,
            selected: 0,
            caret_on: true,
            offset: 0.0,
            icons: HashMap::new(),
            requested: Default::default(),
            loader: None,
            loaded: None,
        }
    }
    /// Prepara una apertura: el campo vacío y las sugerencias con lo que ya hay.
    /// No lee nada del sistema, para que el panel salga en el acto.
    pub fn reset(&mut self) {
        self.query.clear();
        self.offset = 0.0;
        self.caret_on = true;
        self.update_results();
    }
    /// El catálogo de apps actual si aún vale, para no leerlo otra vez.
    pub fn reusable_apps(&self) -> Option<Vec<AppEntry>> {
        self.loaded
            .filter(|at| at.elapsed() < CATALOG_TTL)
            .map(|_| self.apps.clone())
    }
    /// Pone los datos leídos en otro hilo. Lo escrito se mantiene y, si sigue en
    /// la lista, también el resultado elegido.
    pub fn apply(&mut self, catalog: Catalog) {
        if catalog.fresh || self.loaded.is_none() {
            self.loaded = Some(Instant::now());
        }
        self.apps = catalog.apps;
        self.files = catalog.files;
        self.scores = catalog.scores;
        let chosen = self.results.get(self.selected).cloned();
        self.update_results();
        if let Some(index) = chosen.and_then(|c| self.results.iter().position(|r| *r == c)) {
            self.selected = index;
        }
    }
    pub fn load_icons_with(&mut self, loader: IconLoader) {
        self.icons.clear();
        self.requested.clear();
        self.loader = Some(loader);
    }
    fn update_results(&mut self) {
        let text = self.query.text().to_string();
        self.suggesting = text.trim().is_empty();
        if self.suggesting {
            self.results = self.suggestions().into_iter().map(Item::App).collect();
            self.selected = 0;
            return;
        }
        let scores = &self.scores;
        let apps = rank(&self.apps, &text, |e| {
            scores.get(&e.command.to_lowercase()).copied().unwrap_or(0)
        })
        .into_iter()
        .map(|i| self.apps[i].clone())
        .collect();
        self.results = compose(apps, crate::extras::search(&text, &self.files));
        self.selected = 0;
    }
    /// Las apps más usadas (según Windows y GlassBar), para el campo vacío. Sin
    /// uso registrado no se sugiere nada.
    fn suggestions(&self) -> Vec<AppEntry> {
        let score = |e: &AppEntry| self.scores.get(&e.command.to_lowercase()).copied();
        let mut used: Vec<(u64, &AppEntry)> = self
            .apps
            .iter()
            .filter_map(|e| score(e).filter(|&s| s > 0).map(|s| (s, e)))
            .collect();
        used.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        used.into_iter()
            .take(SUGGESTIONS)
            .map(|(_, e)| e.clone())
            .collect()
    }
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Cambia el texto con `change`; si cambia, se buscan otra vez los resultados.
    pub fn edit<R>(&mut self, change: impl FnOnce(&mut TextField) -> R) -> R {
        self.caret_on = true;
        let before = self.query.text().to_string();
        let result = change(&mut self.query);
        if self.query.text() != before {
            self.update_results();
        }
        result
    }
    pub fn insert_text(&mut self, text: &str) {
        self.edit(|field| field.insert(text));
    }
    pub fn blink(&mut self) -> bool {
        self.caret_on = !self.caret_on;
        self.query.selection().is_none()
    }
    pub fn move_selection(&mut self, delta: i32) {
        if self.results.is_empty() {
            return;
        }
        let last = self.results.len() as i32 - 1;
        self.selected = (self.selected as i32 + delta).clamp(0, last) as usize;
    }
    pub fn select(&mut self, index: usize) -> bool {
        let changed = index < self.results.len() && index != self.selected;
        if changed {
            self.selected = index;
        }
        changed
    }
    /// Lo que hace elegir el resultado `index`; con `reveal`, mostrarlo en su carpeta.
    pub fn activate(&self, index: usize, reveal: bool) -> Option<Action> {
        let item = self.results.get(index)?;
        Some(match item {
            Item::App(entry) if reveal => Action::Reveal(entry.clone()),
            Item::App(entry) => Action::Launch(entry.clone()),
            Item::Extra(extra) => match extra.kind {
                Kind::Calc => Action::Copy(extra.entry.command.clone()),
                Kind::File if reveal => Action::Reveal(extra.entry.clone()),
                _ => Action::Open(extra.entry.clone()),
            },
        })
    }

    /// Alto lógico del panel: el campo y, si hay resultados, su lista.
    pub fn height(&self) -> f32 {
        match self.rows().last() {
            None => FIELD_H,
            Some(&(top, _)) => top + ROW_H + LIST_PAD + FOOTER_H,
        }
    }
    /// Grupo del resultado `index`: el primero va solo como mejor resultado (o
    /// resultado de la operación), y los demás por su tipo.
    fn section(&self, index: usize) -> &'static str {
        let Some(item) = self.results.get(index) else {
            return "";
        };
        if self.suggesting {
            return "Más usadas";
        }
        match item {
            Item::Extra(extra) if extra.kind == Kind::Calc => "Resultado",
            _ if index == 0 => "Mejor resultado",
            Item::App(_) => "Apps",
            Item::Extra(extra) => extra.kind.header(),
        }
    }
    /// Borde de arriba de cada fila y si abre un grupo (lleva su título encima).
    fn rows(&self) -> Vec<(f32, bool)> {
        let mut top = FIELD_H + LIST_PAD;
        let mut previous = None;
        (0..self.results.len())
            .map(|index| {
                let section = self.section(index);
                let opens = previous != Some(section);
                if opens {
                    top += SECTION_H;
                }
                previous = Some(section);
                let row = (top, opens);
                top += ROW_H;
                row
            })
            .collect()
    }
    /// Resultado bajo el punto (`x`, `y`), en coordenadas lógicas del panel.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        if !(0.0..WIDTH).contains(&x) {
            return None;
        }
        self.rows()
            .iter()
            .position(|&(top, _)| (top..top + ROW_H).contains(&y))
    }
    /// Lo que falta del nombre del mejor resultado tras lo escrito, para
    /// completarlo con Tab (se dibuja en gris tras el cursor).
    pub fn completion(&self) -> Option<String> {
        let text = self.query.text();
        if self.suggesting
            || text.is_empty()
            || self.query.selection().is_some()
            || self.query.caret() != text.chars().count()
        {
            return None;
        }
        let Some(Item::App(entry)) = self.results.first() else {
            return None;
        };
        let typed = text.chars().count();
        let head: String = entry.name.chars().take(typed).collect();
        (head.to_lowercase() == text.to_lowercase() && entry.name.chars().count() > typed)
            .then(|| entry.name.chars().skip(typed).collect())
    }
    /// Tab: completa el nombre del mejor resultado, con sus mayúsculas. Devuelve
    /// si cambió algo.
    pub fn complete(&mut self) -> bool {
        if self.completion().is_none() {
            return false;
        }
        let Some(Item::App(entry)) = self.results.first() else {
            return false;
        };
        let name = entry.name.clone();
        self.edit(|field| {
            field.clear();
            field.insert(&name);
        });
        true
    }
    pub fn over_text(&self, x: f32, y: f32) -> bool {
        (TEXT_X..TEXT_X + TEXT_W).contains(&x) && (0.0..FIELD_H).contains(&y)
    }
    /// Pulsación del ratón en el campo (en `x`, momento `now`): clic, doble o
    /// triple clic, como en `TextField::press`. Devuelve si empieza un arrastre,
    /// que sigue con `drag_text`.
    pub fn press_text(&mut self, x: f32, extend: bool, now: Instant, double: Duration) -> bool {
        let index = self.char_at(x);
        self.edit(|field| field.press(index, x, extend, now, double));
        self.query.dragging()
    }
    /// Con el botón pulsado desde el campo, el ratón en `x` amplía la selección.
    pub fn drag_text(&mut self, x: f32) {
        let index = self.char_at(x);
        self.edit(|field| field.drag(index));
    }
    /// Carácter del campo más cercano a `x` (antes del que queda a la derecha).
    fn char_at(&self, x: f32) -> usize {
        let target = x - TEXT_X - 1.0 + self.offset;
        let mut left = 0.0;
        let mut index = 0;
        for c in self.query.text().chars() {
            let width = text_width(&c.to_string(), FONT);
            if left + width / 2.0 > target {
                break;
            }
            left += width;
            index += 1;
        }
        index
    }

    pub fn draw(&mut self, image: &mut Pixmap, scale: f32) {
        if let Some(loader) = &self.loader {
            for (command, icon) in loader.drain() {
                self.requested.remove(&command);
                self.icons.insert(command, icon);
            }
        }
        image.fill(tiny_skia::Color::TRANSPARENT);
        let height = self.height();
        fill_rounded(
            image,
            crate::glass::panel(),
            scale,
            scale,
            (WIDTH - 2.0) * scale,
            (height - 2.0) * scale,
            RADIUS * scale,
        );
        // Borde blanco que separa el panel de lo que haya detrás.
        stroke_rounded(
            image,
            [255, 255, 255, 150],
            scale,
            scale,
            (WIDTH - 2.0) * scale,
            (height - 2.0) * scale,
            RADIUS * scale,
            scale * 1.25,
        );
        crate::launcher::draw_magnifier(image, 28.0 * scale, FIELD_H / 2.0 * scale, scale * 1.3);
        self.draw_field(image, scale);
        if self.results.is_empty() {
            return;
        }
        fill_rounded(
            image,
            [255, 255, 255, 26],
            scale,
            FIELD_H * scale,
            (WIDTH - 2.0) * scale,
            scale.max(1.0),
            0.0,
        );
        for (index, (top, opens)) in self.rows().into_iter().enumerate() {
            if opens {
                let size = SECTION_FONT * scale;
                let (ascent, descent) = line_metrics(size);
                let cy = (top - SECTION_H / 2.0 + 2.0) * scale;
                crate::clock::draw_text_semibold_on_baseline(
                    image,
                    &self.section(index).to_uppercase(),
                    18.0 * scale,
                    (cy - (ascent + descent) / 2.0 + ascent).round(),
                    size,
                    0.72,
                );
            }
            self.draw_row(image, index, top, scale);
        }
        self.draw_footer(image, height, scale);
    }

    /// Teclas de las acciones, en el pie: se descubren sin leer la documentación.
    fn draw_footer(&self, image: &mut Pixmap, height: f32, scale: f32) {
        let top = height - FOOTER_H;
        fill_rounded(
            image,
            [255, 255, 255, 20],
            scale,
            top * scale,
            (WIDTH - 2.0) * scale,
            scale.max(1.0),
            0.0,
        );
        let mut hints = vec![("↑ ↓", "moverse"), ("Enter", "abrir")];
        // Solo las apps y los archivos se pueden mostrar en su carpeta.
        let revealable = match self.results.get(self.selected) {
            Some(Item::App(_)) => true,
            Some(Item::Extra(extra)) => extra.kind == Kind::File,
            None => false,
        };
        if !self.suggesting && revealable {
            hints.push(("Ctrl+Enter", "mostrar en carpeta"));
        }
        if self.completion().is_some() {
            hints.push(("Tab", "completar"));
        }
        hints.push(("Esc", "cerrar"));
        let size = FOOTER_FONT * scale;
        let (ascent, descent) = line_metrics(size);
        let cy = (top + FOOTER_H / 2.0) * scale;
        let baseline = (cy - (ascent + descent) / 2.0 + ascent).round();
        let mut x = 18.0 * scale;
        for (keys, what) in &hints {
            // La tecla en una cápsula con borde, como una tecla; su acción al lado.
            let key_w = text_width(keys, size) + 10.0 * scale;
            crate::apps::stroke_rounded(
                image,
                [255, 255, 255, 70],
                x,
                cy - 9.0 * scale,
                key_w,
                18.0 * scale,
                4.0 * scale,
                scale * 0.75,
            );
            crate::clock::draw_text_semibold_on_baseline(
                image,
                keys,
                x + 5.0 * scale,
                baseline,
                size,
                0.9,
            );
            x += key_w + 6.0 * scale;
            draw_text_on_baseline(image, what, x, baseline, size, 0.72);
            x += text_width(what, size) + 16.0 * scale;
        }
    }

    fn draw_field(&mut self, image: &mut Pixmap, scale: f32) {
        let size = FONT * scale;
        let (ascent, descent) = line_metrics(size);
        let line_top = ((FIELD_H * scale - (ascent + descent)) / 2.0).round();
        let baseline = line_top + ascent.round();
        let Some(mut layer) = Pixmap::new(
            (TEXT_W * scale).ceil() as u32,
            (FIELD_H * scale).ceil() as u32,
        ) else {
            return;
        };
        let text = self.query.text();
        let width_to = |chars: usize| {
            let prefix: String = text.chars().take(chars).collect();
            text_width(&prefix, size)
        };
        // Si el texto no cabe, se desplaza para seguir al cursor.
        let caret = width_to(self.query.caret());
        let room = layer.width() as f32 - 2.0 * scale;
        let mut offset = self.offset * scale;
        if caret - offset > room {
            offset = caret - room;
        }
        offset = offset
            .min(caret)
            .min((text_width(text, size) - room).max(0.0))
            .max(0.0);
        self.offset = offset / scale;
        if text.is_empty() {
            draw_text_on_baseline(
                &mut layer,
                "Buscar apps, archivos, ajustes o calcular",
                0.0,
                baseline,
                size,
                0.6,
            );
        } else {
            if let Some((start, end)) = self.query.selection() {
                let left = width_to(start) - offset + scale;
                fill_rounded(
                    &mut layer,
                    crate::accent::with_alpha(crate::accent::current().light, 110),
                    left,
                    line_top,
                    width_to(end) - offset + scale - left,
                    ascent + descent,
                    2.0 * scale,
                );
            }
            draw_text_on_baseline(&mut layer, text, -offset, baseline, size, 1.0);
            if let Some(rest) = self.completion() {
                let after = text_width(text, size) - offset;
                draw_text_on_baseline(&mut layer, &rest, after, baseline, size, 0.5);
            }
        }
        if self.query.selection().is_none() && self.caret_on {
            fill_rounded(
                &mut layer,
                [235, 240, 250, 220],
                (caret - offset + scale).round(),
                line_top,
                (1.5 * scale).max(1.0),
                ascent + descent,
                0.0,
            );
        }
        image.draw_pixmap(
            (TEXT_X * scale).round() as i32,
            0,
            layer.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    fn draw_row(&mut self, image: &mut Pixmap, index: usize, y: f32, scale: f32) {
        if index == self.selected {
            // Gris claro con contorno de énfasis: el texto blanco se lee igual que
            // en las demás filas y el contorno marca lo que abre Enter.
            let (x, w) = (LIST_PAD * scale, (WIDTH - LIST_PAD * 2.0) * scale);
            fill_rounded(
                image,
                [255, 255, 255, 26],
                x,
                y * scale,
                w,
                ROW_H * scale,
                8.0 * scale,
            );
            stroke_rounded(
                image,
                crate::accent::current().light,
                x + scale,
                (y + 1.0) * scale,
                w - 2.0 * scale,
                (ROW_H - 2.0) * scale,
                7.0 * scale,
                scale * 2.0,
            );
        }
        let item = self.results[index].clone();
        let icon_x = 18.0;
        let cy = y + ROW_H / 2.0;
        let glyph = match &item {
            Item::Extra(extra) => extra.kind.glyph(),
            Item::App(_) => None,
        };
        match glyph {
            Some(glyph) => draw_icon(
                image,
                glyph,
                (icon_x + ICON / 2.0) * scale,
                cy * scale,
                18.0 * scale,
                0.9,
            ),
            None => self.draw_entry_icon(image, item.entry(), icon_x, cy - ICON / 2.0, scale),
        }
        // El tipo ya lo dice el título del grupo: a la derecha, solo lo que hace
        // Enter en la fila elegida.
        let detail = match &item {
            _ if index != self.selected => "",
            Item::Extra(extra) if extra.kind == Kind::Calc => "Enter copia",
            _ => "Enter abre",
        };
        let detail_size = DETAIL_FONT * scale;
        let detail_w = text_width(detail, detail_size);
        let right = (WIDTH - 22.0) * scale;
        let (ascent, descent) = line_metrics(detail_size);
        let baseline = (cy * scale - (ascent + descent) / 2.0 + ascent).round();
        draw_text_on_baseline(image, detail, right - detail_w, baseline, detail_size, 0.72);

        let size = ROW_FONT * scale;
        let x = (icon_x + ICON + 14.0) * scale;
        let room = right - detail_w - 16.0 * scale - x;
        // El resultado de una operación, como respuesta: más grande y en semibold.
        let calc = matches!(&item, Item::Extra(e) if e.kind == Kind::Calc);
        let size = if calc { size * 1.2 } else { size };
        let name = fit_text(&item.entry().name, size, room);
        let (ascent, descent) = line_metrics(size);
        let baseline = (cy * scale - (ascent + descent) / 2.0 + ascent).round();
        if calc {
            crate::clock::draw_text_semibold_on_baseline(image, &name, x, baseline, size, 1.0);
        } else {
            draw_text_on_baseline(image, &name, x, baseline, size, 1.0);
        }
    }

    /// Icono de una app o un archivo; si aún no está, se pide al hilo de carga y
    /// se dibuja cuando llegue.
    fn draw_entry_icon(
        &mut self,
        image: &mut Pixmap,
        entry: &AppEntry,
        x: f32,
        y: f32,
        scale: f32,
    ) {
        if !self.icons.contains_key(&entry.command) {
            if let Some(loader) = &self.loader {
                if self.requested.insert(entry.command.clone()) {
                    loader.request(&entry.command);
                }
                return;
            }
            let icon = crate::icons::load(&entry.command);
            self.icons.insert(entry.command.clone(), icon);
        }
        let Some(Some(icon)) = self.icons.get(&entry.command) else {
            return;
        };
        let side = (ICON * scale).round().max(1.0);
        let transform =
            Transform::from_scale(side / icon.width() as f32, side / icon.height() as f32)
                .post_translate((x * scale).round(), (y * scale).round());
        image.draw_pixmap(
            0,
            0,
            icon.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bicubic,
                ..Default::default()
            },
            transform,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> AppEntry {
        AppEntry {
            name: name.into(),
            command: format!("C:\\{name}.lnk"),
        }
    }
    fn names(apps: &[AppEntry], query: &str, score: impl Fn(&AppEntry) -> u64) -> Vec<String> {
        rank(apps, query, score)
            .into_iter()
            .map(|i| apps[i].name.clone())
            .collect()
    }

    #[test]
    fn prefix_beats_word_prefix_and_contains() {
        let apps = [
            app("Notas rápidas"),
            app("Bloc de notas"),
            app("Notepad++"),
            app("Anotaciones"),
        ];
        assert_eq!(
            names(&apps, "not", |_| 0),
            ["Notas rápidas", "Notepad++", "Bloc de notas", "Anotaciones"]
        );
    }

    #[test]
    fn initials_find_multi_word_apps() {
        let apps = [app("Visual Studio Code"), app("Visor de fotos")];
        assert_eq!(names(&apps, "vsc", |_| 0), ["Visual Studio Code"]);
    }

    #[test]
    fn ignores_case_and_accents() {
        let apps = [app("Configuración"), app("Calculadora")];
        assert_eq!(names(&apps, "CONFIGURACION", |_| 0), ["Configuración"]);
    }

    #[test]
    fn usage_breaks_ties_within_the_same_tier() {
        let apps = [app("TextEdit"), app("Terminal")];
        let score = |e: &AppEntry| if e.name == "Terminal" { 50 } else { 1 };
        assert_eq!(names(&apps, "te", score), ["Terminal", "TextEdit"]);
    }

    #[test]
    fn empty_query_has_no_results() {
        assert!(rank(&[app("Terminal")], "   ", |_| 0).is_empty());
    }

    #[test]
    fn web_search_stays_last_when_the_list_is_full() {
        let apps: Vec<_> = (0..10).map(|i| app(&format!("App {i}"))).collect();
        let web = Extra {
            kind: Kind::Web,
            entry: app("web"),
            detail: String::new(),
        };
        let calc = Extra {
            kind: Kind::Calc,
            entry: app("= 4"),
            detail: String::new(),
        };
        let items = compose(apps, vec![calc.clone(), web.clone()]);
        assert_eq!(items.len(), MAX_APPS + 2);
        assert_eq!(items.first(), Some(&Item::Extra(calc)));
        assert_eq!(items.last(), Some(&Item::Extra(web)));
    }

    #[test]
    fn typing_selects_the_top_hit_and_enter_launches_it() {
        let mut state = SpotlightState::with_apps(vec![app("Safari"), app("Sistema")]);
        state.insert_text("saf");
        assert_eq!(state.selected(), 0);
        assert_eq!(
            state.activate(state.selected(), false),
            Some(Action::Launch(app("Safari")))
        );
        assert_eq!(
            state.activate(state.selected(), true),
            Some(Action::Reveal(app("Safari")))
        );
    }

    #[test]
    fn mouse_selects_text_in_the_field() {
        let mut state = SpotlightState::with_apps(vec![app("Safari")]);
        state.insert_text("visual studio");
        let double = Duration::from_millis(500);
        let start = Instant::now();
        let at = |prefix: &str| TEXT_X + 1.0 + text_width(prefix, FONT);
        assert!(state.over_text(at("vis"), FIELD_H / 2.0));
        // Clic y arrastre.
        assert!(state.press_text(at("vi"), false, start, double));
        state.drag_text(at("visual st"));
        assert_eq!(state.query.selected_text().as_deref(), Some("sual st"));
        state.query.release();
        // Doble clic: la palabra.
        let later = start + Duration::from_secs(2);
        state.press_text(at("visual stu"), false, later, double);
        state.press_text(
            at("visual stu"),
            false,
            later + Duration::from_millis(100),
            double,
        );
        assert_eq!(state.query.selected_text().as_deref(), Some("studio"));
    }

    #[test]
    fn panel_grows_with_results_and_rows_are_hit_tested() {
        let mut state = SpotlightState::with_apps(vec![app("Safari")]);
        assert_eq!(state.height(), FIELD_H);
        state.insert_text("saf");
        assert!(state.height() > FIELD_H);
        // La primera fila va bajo el título de su grupo, que no es un resultado.
        assert_eq!(state.hit_test(100.0, FIELD_H + LIST_PAD + 1.0), None);
        let first = FIELD_H + LIST_PAD + SECTION_H;
        assert_eq!(state.hit_test(100.0, first + 1.0), Some(0));
        assert_eq!(state.completion().as_deref(), Some("ari"));
        assert!(state.complete());
        assert_eq!(state.query.text(), "Safari");
        assert_eq!(state.hit_test(100.0, 10.0), None);
    }

    #[test]
    fn data_arriving_later_keeps_the_query_and_the_chosen_result() {
        let mut state = SpotlightState::new();
        assert!(state.reusable_apps().is_none());
        state.reset();
        state.insert_text("s");
        // Sin datos aún solo sale la búsqueda web.
        assert!(!matches!(state.activate(0, false), Some(Action::Launch(_))));
        let catalog = |apps: Vec<AppEntry>, fresh| Catalog {
            apps,
            files: Vec::new(),
            scores: HashMap::new(),
            fresh,
        };
        state.apply(catalog(vec![app("Safari"), app("Sistema")], true));
        assert_eq!(state.query.text(), "s");
        state.move_selection(1);
        let chosen = state.activate(state.selected(), false);
        assert!(chosen.is_some());
        // Llega otra lectura con una app más delante: lo elegido no cambia.
        state.apply(catalog(
            vec![app("Spotify"), app("Safari"), app("Sistema")],
            false,
        ));
        assert_eq!(state.activate(state.selected(), false), chosen);
        assert!(state.reusable_apps().is_some());
    }
}
