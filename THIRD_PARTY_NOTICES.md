# Avisos de terceros y procedencia

El código fuente propio de **Cuerdas** se publica bajo la [licencia MIT](LICENSE).

## Especificaciones y tablas musicales (`src/data.rs`)

- **Programas General MIDI (`GM`).** Se cotejaron los 128 nombres por número. Los índices 0–127 corresponden a los programas 1–128 del mapa GM1. [MIDI Association, GM1](https://midi.org/general-midi-level-1) · [Tabla de programas](https://www.sessionville.com/articles/understanding-general-midi)
- **Percusión (`DRUMS`).** Las notas 35–81 se cotejaron con el mapa GM1. Las extensiones 27–34 y 82–87 se cotejaron con el kit estándar GM2. Cuerdas muestra «High Bongo» para la nota 60 que figura como «Hi Bongo» en el mapa GM1. [Mapa GM1, Carnegie Mellon](https://www.cs.cmu.edu/~music/cmp/archives/cmsip/readings/GMSpecs_PercMap.htm) · [MIDI Association, GM2](https://midi.org/general-midi-2) · [Implementación GM2 de Roland, p. 12](https://static.roland.com/assets/media/pdf/FP-90_FP-60_MIDI_Imple_eng02_W.pdf#page=12)

### Referencias de las 40 afinaciones

| Afinaciones | Referencias |
| --- | --- |
| Guitarra de 6 y 7 cuerdas, estándar y bajadas de medio tono, un tono y dos tonos | [Notas de concierto y frecuencias](https://www.rapidtables.com/tools/tuner.html) · [D’Addario](https://www.daddario.com/en-eu/blogs/guitar/how-to-tune-a-guitar) · [Do estándar](https://guitarcomposerstoolbox.com/c-standard-tuning/) |
| Drop D, Double Drop D, Drop C, Drop B y DADGAD | [Fender](https://www.fender.com/articles/setup/alternate-guitar-tuning) · [Takamine](https://www.esptakamine.com/articles/2018438-a-whole-new-world-the-takamine-guide-to-alternate-tunings) |
| Do, re, mi, sol y la abiertos (mayores) | [Notas de concierto y frecuencias](https://www.rapidtables.com/tools/tuner.html) · [D’Addario](https://www.daddario.com/en-eu/blogs/guitar/how-to-tune-a-guitar) |
| Do menor, do6, re menor, mi menor, sol menor y la menor abiertos | [Do menor](https://ragajunglism.org/tunings/menu/open-cm/) · [Do6](https://ragajunglism.org/tunings/menu/mauna-loa-c/) · [Re y sol menores](https://acousticguitar.com/getting-started-with-alternate-tunings/) · [Mi menor](https://www.guitar-chord.org/articles/open-em-tuning.html) · [La menor](https://gtdb.org/eaeace?variation=0) |
| Nashville y adaptación para guitarra de laúd renacentista o vihuela | [Nashville, Guitar World](https://www.guitarworld.com/lessons/techniques/nashville-tuning-explained) · [Adaptación para guitarra, Guitarra Magazine, p. 8](https://www.digitalguitararchive.com/wp-content/uploads/2022/06/GuitarraMagazine-57.pdf#page=8) |
| Bajo de 4, 5 y 6 cuerdas, Drop D y bajadas de medio tono, un tono y dos tonos | [Notas de concierto y frecuencias](https://www.rapidtables.com/tools/tuner.html) · [Re estándar](https://urtuner.com/bass-tuner/d-standard/) · [Do estándar](https://tunemode.io/bass/tunings/bass-c-standard) |
| Banjo en sol abierto, sol modal, Drop C y re abierto con bordón la4 | [Deering](https://deeringbanjos.gorgias.help/en-US/https-help-deeringbanjos-com-migration-knowledge-how-to-tune-a-banjo-4178597) · [Gold Tone](https://goldtonemusicgroup.com/articles/2023/01/05/tuning-your-banjo/) |
| Ukelele en do y barítono, mandolina, violín, viola y violonchelo | [Notas de concierto y frecuencias](https://www.rapidtables.com/tools/tuner.html) |

El catálogo guarda las cuerdas por orden físico, desde la última hasta la primera, incluso cuando una cuerda anterior suena más aguda. El programa MIDI sugerido para cada afinación es un valor de reproducción de Cuerdas.

La primera versión de estas tablas (`GM`, `DRUMS` y afinaciones) utilizó datos de referencia de Guitar Pro. Las entradas actuales —los 128 programas General MIDI, las 61 notas de percusión GM1/GM2 y las 40 afinaciones— fueron revisadas y cotejadas con las especificaciones y fuentes públicas enlazadas arriba.

## Dependencias compiladas (Rust / Cargo)

El paquete macOS para Apple Silicon incluye `THIRD-PARTY-LICENSES.txt` en `Cuerdas.app/Contents/Resources/Licenses/`. Contiene los avisos de las dependencias de Cargo y los textos de licencia de las fuentes embebidas. La app usa cuatro fuentes de `epaint_default_fonts`:

- **Hack Regular**, MIT y Bitstream Vera.
- **Noto Emoji**, SIL Open Font License 1.1.
- **Ubuntu Light**, Ubuntu Font Licence 1.0.
- **Emoji Icon Font**, MIT.

El inventario corresponde a `cargo tree --locked --target aarch64-apple-darwin -e normal,build`.

## Herramientas opcionales de IA local (descarga separada del usuario)

Cuerdas no distribuye ni empaqueta estos paquetes ni sus pesos de modelos. Cuando el usuario los instala explícitamente desde **Asistente → Herramientas de audio opcionales…**, aplican sus licencias respectivas:

- **Demucs** (`htdemucs_6s`): licencia MIT
- **Basic Pitch** (Spotify): licencia Apache-2.0
- **PyTorch / TorchAudio**: licencia tipo BSD-3-Clause
- **FFmpeg** (requisito del sistema instalado por el usuario): LGPL / GPL según la compilación

## Aviso de marcas

*Guitar Pro* es una marca registrada de Arobas Music. Cuerdas es un proyecto independiente compatible con los formatos de archivo mencionados y no está afiliado, respaldado ni patrocinado por Arobas Music.
