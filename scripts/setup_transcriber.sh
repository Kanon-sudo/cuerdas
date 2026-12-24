#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
APP_SUPPORT="${CUERDAS_DATA_DIR:-$HOME/Library/Application Support/Cuerdas}"
component="${1:-all}"
case "$component" in
  demucs|basic-pitch|all) ;;
  *) echo "Uso: setup_transcriber.sh [demucs|basic-pitch|all]" >&2; exit 2 ;;
esac
VENV_DIR="$APP_SUPPORT/transcriber-venv"

# Locate uv across standard PATH and Homebrew / ~/.local locations
UV_BIN=""
for cand in "$(command -v uv || true)" /opt/homebrew/bin/uv /usr/local/bin/uv "$HOME/.local/bin/uv"; do
  if [[ -n "$cand" && -x "$cand" ]]; then
    UV_BIN="$cand"
    break
  fi
done
if [[ -z "$UV_BIN" ]]; then
  echo "ERROR: 'uv' no encontrado. Instálalo con: curl -LsSf https://astral.sh/uv/install.sh | sh" >&2
  exit 1
fi

# Verify ffmpeg availability (required for decoding audio/video)
FFMPEG_BIN=""
for cand in "$(command -v ffmpeg || true)" /opt/homebrew/bin/ffmpeg /usr/local/bin/ffmpeg; do
  if [[ -n "$cand" && -x "$cand" ]]; then
    FFMPEG_BIN="$cand"
    break
  fi
done
if [[ -z "$FFMPEG_BIN" ]]; then
  echo "ERROR: 'ffmpeg' no encontrado. Instálalo con: brew install ffmpeg" >&2
  exit 1
fi

mkdir -p "$APP_SUPPORT"
# Serializa las instalaciones que comparten el entorno, incluso entre dos procesos.
if [[ "${2:-}" != "--locked" ]]; then
  exec /usr/bin/lockf -k -t 0 "$APP_SUPPORT/setup.lock" /bin/bash "$0" "$component" --locked
fi
python="$VENV_DIR/bin/python"
if [[ ! -x "$python" ]]; then
  "$UV_BIN" venv --python 3.11 --allow-existing "$VENV_DIR"
fi

# Un intento incompleto se puede reparar desde la app. El otro componente conserva su estado.
if [[ "$component" != "basic-pitch" ]]; then touch "$VENV_DIR/.demucs-pending"; fi
if [[ "$component" != "demucs" ]]; then touch "$VENV_DIR/.basic-pitch-pending"; fi

packages=("setuptools<81" "numpy<2" "librosa>=0.10.1" "soundfile>=0.12.1" "scipy>=1.11")
if [[ "$component" != "basic-pitch" ]]; then
  packages+=("torch>=2.2,<2.6" "torchaudio>=2.2,<2.6" "demucs>=4.0.1")
fi
if [[ "$component" != "demucs" ]]; then
  packages+=("basic-pitch>=0.3.3" "onnxruntime>=1.17")
fi
"$UV_BIN" pip install --no-progress --python "$python" "${packages[@]}"

"$python" -c 'import numpy, librosa, soundfile, scipy'
if [[ "$component" != "demucs" ]]; then
  "$python" - <<'PYTHON'
from pathlib import Path
from basic_pitch import ICASSP_2022_MODEL_PATH
from basic_pitch.inference import predict
import onnxruntime
model = Path(ICASSP_2022_MODEL_PATH).with_suffix(".onnx")
onnxruntime.InferenceSession(str(model), providers=["CPUExecutionProvider"])
PYTHON
  rm -f "$VENV_DIR/.basic-pitch-pending"
fi
if [[ "$component" != "basic-pitch" ]]; then
  "$python" -c 'from demucs.pretrained import get_model; get_model("htdemucs_6s")'
  rm -f "$VENV_DIR/.demucs-pending"
fi
cp "$SCRIPT_DIR/transcribe_audio.py" "$APP_SUPPORT/transcribe_audio.py"
echo "Instalación verificada."
