# Política de Privacidad de GlassBar

**GlassBar** funciona 100% de forma local en tu computadora:

1. **Sin telemetría ni rastreo:** GlassBar no recopila, almacena ni envía ninguna información personal, estadística de uso o datos a servidores externos.
2. **Sin conexión de red obligatoria:** La aplicación funciona completamente fuera de línea. La única conexión que hace por su cuenta es buscar actualizaciones (ver punto 6); si no hay red, simplemente no las encuentra. La búsqueda del lanzador se resuelve en el equipo: solo si eliges "Buscar en la web" se abre tu navegador con lo escrito, en Bing.
3. **Acceso a procesos:** La detección de ventanas y aplicaciones abiertas se realiza en memoria local únicamente para mostrar los estados activos en la barra de tareas.
4. **Código abierto:** Todo el código fuente está disponible para auditoría y contribución bajo la licencia MIT.
5. **Configuración e historial locales:** Los programas anclados y las aplicaciones abiertas desde GlassBar se conservan únicamente en `%LOCALAPPDATA%\GlassBar\apps.json` y `recent.json`. Los estilos, en `styles.json`, en la misma carpeta. `tray-icons.json` recuerda los iconos de la bandeja de los demás programas (su ventana, su ejecutable y su mensaje de aviso, sin los nombres de los iconos) para recuperarlos al volver a abrir GlassBar. `diagnostico.log` anota la versión de Windows y qué interfaces internas de Windows respondieron, sin datos personales. Estos archivos no se envían a ningún servidor.
6. **Actualizaciones:**
   - **Cuándo:** GlassBar pregunta a GitHub por la última versión publicada poco después de arrancar y luego cada 6 horas.
   - **Qué se envía:** nada del equipo ni del uso. Solo una petición a `github.com` (la lista de sumas de la última versión) con la versión de GlassBar como identificación. Como en cualquier conexión, GitHub ve la dirección IP.
   - **Al actualizar:** el instalador se descarga de GitHub y se comprueba con su suma SHA-256 antes de ejecutarlo.
   - **Al momento:** "Buscar actualizaciones", en el menú de GlassBar, pregunta ya sin esperar.
