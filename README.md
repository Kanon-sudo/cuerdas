# Cuerdas

Editor nativo de partituras y tablaturas para **macOS**, con reproducción General MIDI integrada, soporte para SoundFonts personalizados, transcripción de audio a tablatura 100 % local con IA y un servidor **MCP (Model Context Protocol)** en vivo para componer o editar junto con agentes de IA.

![Demo de reproducción en vivo de Cuerdas](assets/demo.gif)

## Vistas previas

<table>
  <tr>
    <td align="center"><b>Modo oscuro (<i>Midnight Shred</i>)</b></td>
    <td align="center"><b>Modo papel claro (<i>Hoja Clara</i>)</b></td>
  </tr>
  <tr>
    <td><img src="assets/cuerdas-dark.png" alt="Cuerdas en modo oscuro Midnight Shred" width="100%" /></td>
    <td><img src="assets/cuerdas-light.png" alt="Cuerdas en modo papel claro Hoja Clara" width="100%" /></td>
  </tr>
  <tr>
    <td align="center"><b>Servidor MCP en vivo</b></td>
    <td align="center"><b>Transcripción local con IA (opcional)</b></td>
  </tr>
  <tr>
    <td><img src="assets/cuerdas-mcp.png" alt="Diálogo de conexión MCP en vivo" width="100%" /></td>
    <td><img src="assets/cuerdas-audio-tools.png" alt="Diálogo de herramientas opcionales de audio (Demucs y Basic Pitch)" width="100%" /></td>
  </tr>
</table>

## Características principales

- **Compatibilidad amplia de formatos:** abre archivos `.gp3`, `.gp4`, `.gp5`, `.gpx` y `.gp`; guarda en `.gp5` y exporta a **MIDI** (`.mid`) y **tablatura ASCII** (`.txt`).
- **Edición completa en notación estándar y tablatura:** múltiples pistas y voces, repeticiones, casillas de repetición, bends con curva personalizada, armónicos, slides, ligaduras, vibrato, palm mute, let ring, trémolo y entrenador de velocidad en bucle.
- **Motor de audio nativo de baja latencia:** usa el sintetizador General MIDI de AudioToolbox en macOS sin dependencias externas y permite cargar bancos **SoundFont / DLS** (`.sf2`, `.dls`).
- **Transcripción de audio 100 % local (opcional):** separa mezclas en 6 instrumentos con **Demucs** (`htdemucs_6s`, acelerado por GPU Apple Silicon MPS) y transcribe melodías y acordes con **Basic Pitch de Spotify** (ONNX Runtime), cuantizando y digitando automáticamente en el diapasón.
- **Servidor MCP integrado en vivo (`cuerdas --mcp`):** conecta Claude Desktop, Cursor, Antigravity u otros clientes MCP. Si la ventana de Cuerdas está abierta, las ediciones del agente aparecen al instante en pantalla con soporte completo de **Deshacer (`Cmd+Z`)**; si está cerrada, opera en modo headless. Incluye además un puente opcional **Streamable HTTP** (`scripts/mcp_http_bridge.py`).

---

## Instalación desde Releases (macOS)

1. Descarga el archivo **`.dmg`** (o **`.zip`**) más reciente desde la pestaña **Releases** de GitHub.
2. Si descargaste el `.dmg`, ábrelo y arrastra **Cuerdas.app** a la carpeta **Applications** (si descargaste el `.zip`, descomprímelo y mueve `Cuerdas.app` a `/Applications`).
3. Si descargaste `SHA256SUMS.txt`, abre Terminal en la carpeta de descarga y comprueba que el archivo que vas a instalar figure con el resultado `OK`.

   ```bash
   shasum -a 256 -c --ignore-missing SHA256SUMS.txt
   ```

4. Consulta el estado de firma en las notas de esa versión. Si macOS indica que no puede verificar al desarrollador y confías en la descarga, intenta abrir Cuerdas y selecciona **Abrir de todos modos** en **Privacidad y seguridad**. [Guía de Apple](https://support.apple.com/es-mx/guide/mac-help/mh40616/mac)

### Requisitos del sistema

- **Entorno probado:** Apple Silicon (`arm64`) con **macOS 27.2.1**.
- **Versión mínima declarada:** `LSMinimumSystemVersion = 12.0` (macOS 12 Monterey). La compatibilidad real con macOS 12 y versiones intermedias aún está pendiente de validación.
- *Nota:* actualmente el motor de síntesis AudioToolbox y las rutas de `~/Library/Application Support/Cuerdas` están implementados exclusivamente para macOS.

---

## Compilar y empaquetar desde código fuente

Necesitas **Rust** (`rustup` / `cargo`), **Python 3** (incluido con las herramientas de línea de comandos de Xcode para generar el ícono `.icns`) y **Xcode Command Line Tools**.

```bash
# Ejecutar la suite de pruebas
cargo test --locked

# Construir Cuerdas.app en la raíz del proyecto
./scripts/bundle_mac.sh

# O construir Cuerdas.app + paquetes de distribución (.zip, .dmg y SHA256SUMS.txt en ./dist)
./scripts/bundle_mac.sh --package
```

---

## Conectar un agente de IA por MCP

### 1. Transporte `stdio` (Claude Desktop, Cursor, Antigravity, etc.)

Abre Cuerdas y ve a **Ayuda → Conectar mi agente (MCP)…** para copiar con un clic el bloque JSON con la ruta exacta de tu instalación, o agrégalo manualmente:

```json
{
  "mcpServers": {
    "cuerdas": {
      "command": "/Applications/Cuerdas.app/Contents/MacOS/cuerdas",
      "args": ["--mcp"]
    }
  }
}
```

Para verificar la conexión, pídele a tu agente que llame a `get_song_overview` y te indique el título, el tempo y las pistas de la partitura abierta.

### 2. Puente `Streamable HTTP` local (opcional)

Para clientes MCP que se conectan mediante HTTP local (por ejemplo en `http://127.0.0.1:8765/mcp`):

```bash
python3 scripts/mcp_http_bridge.py --port 8765
```

*(También disponible dentro del paquete en `/Applications/Cuerdas.app/Contents/Resources/mcp_http_bridge.py`).*

Por seguridad, el puente exige autenticación Bearer / `X-API-Key` por defecto (si omites `--token`, genera un token aleatorio y lo muestra al iniciar), valida los encabezados `Origin` y `Host` para bloquear peticiones externas desde navegadores y aísla cada `Mcp-Session-Id` en su propio subproceso `cuerdas --mcp`.

Configura tu cliente con el encabezado `Authorization: Bearer <token>`. El puente usa el transporte con sesiones de MCP. El cliente envía `initialize`, conserva el `Mcp-Session-Id` de la respuesta y lo adjunta a las siguientes peticiones. Con Cuerdas abierta, todas las sesiones editan la partitura visible. Antes de crear o abrir otra por MCP, guarda los cambios con `save_file` en formato GP5. [Transporte MCP con sesiones](https://modelcontextprotocol.io/specification/2025-03-26/basic/transports)

---

## Transcripción de audio con IA local (opcional)

Cuerdas funciona de inmediato sin instalar Python ni modelos de IA. Si deseas transcribir archivos de audio o video (`.mp3`, `.wav`, `.flac`, `.m4a`, `.mp4`, etc.) a tablatura:

1. Instala los prerrequisitos del sistema:
   - [`uv`](https://docs.astral.sh/uv/): `curl -LsSf https://astral.sh/uv/install.sh | sh`
   - `ffmpeg`: `brew install ffmpeg`
2. En Cuerdas, abre **Asistente → Herramientas de audio opcionales…** e instala:
   - **Basic Pitch de Spotify** (suficiente para grabaciones de un instrumento solista).
   - **Demucs** (para separar mezclas completas en guitarra, bajo, piano, batería, voz y otros).

También puedes instalar el entorno desde Terminal con:

```bash
./scripts/setup_transcriber.sh all
```

El entorno aislado se crea en `~/Library/Application Support/Cuerdas/transcriber-venv` sin modificar el Python del sistema.

---

## SoundFonts personalizados (`.sf2` / `.dls`)

Coloca tus bancos `.sf2` o `.dls` en:

```text
~/Library/Application Support/Cuerdas/SoundFonts/
```

O cárgalos directamente desde el menú de audio dentro de Cuerdas. La preferencia del banco seleccionado se guarda automáticamente entre sesiones.

---

## Uso desde línea de comandos

```text
cuerdas [partitura]             Abre la interfaz gráfica (opcionalmente cargando un archivo)
cuerdas --mcp                   Inicia el servidor MCP por stdio
cuerdas --check ARCHIVOS...     Valida lectura y regrabación GP5 en lote (modo headless)
cuerdas --dump ARCHIVO [rt]     Imprime representación textual de compases y notas
cuerdas --version               Muestra la versión instalada
cuerdas --help                  Muestra la ayuda de opciones
```

---

## Licencia y aviso de marcas

- El código fuente de **Cuerdas** se distribuye bajo la [Licencia MIT](LICENSE).
- Consulta [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) para el detalle de procedencia de `src/data.rs`, licencias de crates/fuentes embebidas y herramientas opcionales de IA (`Demucs`, `Basic Pitch`, `PyTorch`, `FFmpeg`).
- Los [textos de licencia de las dependencias y fuentes](licenses/THIRD-PARTY-LICENSES.txt) también se incluyen dentro del paquete en `Cuerdas.app/Contents/Resources/Licenses/`.
- *Guitar Pro* es una marca registrada de Arobas Music. Cuerdas es un proyecto independiente y no está afiliado, respaldado ni patrocinado por Arobas Music.
